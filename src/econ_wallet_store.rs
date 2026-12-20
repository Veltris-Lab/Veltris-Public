//! Wallet key material and persistent wallet storage (Phase 115).
//!
//! **Not consensus, and deliberately the only file that touches secret bytes.**
//! Everything that can hold a private key lives here — [`SecretKey`],
//! [`WalletKey`], [`Keyring`], and the on-disk format — so the rules about
//! redaction and zeroization are enforced in one place:
//!
//! - `Debug` for every secret-bearing type is **hand-written and redacted**; a
//!   private key can never reach a log, a panic message, or an error string.
//! - [`SecretKey`] zeroizes its buffer on drop (`zeroize`), and the file buffer
//!   read from disk is zeroized after parsing.
//! - Errors carry paths, lengths, and versions — never key material.
//!
//! Wallet storage is **separate from chain storage**: nothing here is written to
//! the economic store, the body store, the header store, or any chain
//! configuration, and the wallet file is never placed inside them by this module.
//!
//! # File format (`wallet.vwlt`)
//!
//! All integers little-endian.
//!
//! ```text
//! magic        [4]   "VWLT"
//! version      u32   = 1
//! network      u8    0 mainnet | 1 testnet | 2 devnet
//! flags        u8    0 (reserved; an encryption flag when that lands)
//! reserved     [2]   zero
//! chain_id     u32   the sighash chain id this wallet signs for
//! birth_height u64   the height a rescan may start from
//! key_count    u32
//! per key, ordered by pkh (deterministic):
//!   kind       u8    0 secret | 1 watch-only pubkey | 2 watch-only address
//!   secret     [32]  zeros unless kind 0
//!   pubkey     [32]  zeros when kind 2 (an address reveals no public key)
//!   pkh        [32]  always present; must match the public key for kinds 0 and 1
//!   label_len  u32
//!   label      [n]   UTF-8, <= MAX_LABEL_BYTES
//! integrity    [32]  BLAKE3("Veltris/wallet-store/1" ‖ everything above)
//! ```
//!
//! Writes are **atomic**: a temporary file in the same directory is written,
//! `fsync`ed, and renamed over the target, then the directory is `fsync`ed — a
//! crash leaves either the previous wallet or the new one, never a torn one. The
//! trailing BLAKE3 detects any corruption, and a corrupt file is reported
//! ([`WalletStoreError::Corrupt`]) rather than partially trusted.
//!
//! # Encryption (M-13, docs/wallet/Wallet-Encryption-Design.md)
//!
//! The encrypted form keeps the v1 header and trailer and sets `flags` bit 0;
//! everything that describes the keys — `birth_height`, `key_count` and the key
//! records above — is one Argon2id-keyed XChaCha20-Poly1305 payload:
//!
//! ```text
//! magic        [4]   "VWLT"
//! version      u32   = 1
//! network      u8
//! flags        u8    0x01 (encrypted)
//! reserved     [2]   zero
//! chain_id     u32
//! suite        u8    1 = Argon2id v0x13 (32-byte key) → XChaCha20-Poly1305
//! suite_rsvd   [3]   zero
//! argon2_m_kib u32
//! argon2_t     u32
//! argon2_p     u32
//! salt         [16]  per wallet
//! nonce        [24]  fresh on every write
//! ct_len       u32   ciphertext length, 16-byte tag included
//! ciphertext   [ct_len]  payload ‖ tag; associated data = the 76 bytes above
//! integrity    [32]  BLAKE3, as v1, over everything above
//! ```
//!
//! The trailer is kept so that older binaries reach their `Encrypted` refusal
//! and so storage damage is reported before any key derivation. It is not
//! authentication; the AEAD tag is.
//!
//! **Not used yet.** [`WalletDocument::encode`], [`WalletDocument::decode`],
//! [`save`] and [`load`] are the plaintext codec every caller uses, unchanged:
//! `decode` still refuses an encrypted file with
//! [`WalletStoreError::Encrypted`]. The encrypted codec
//! ([`classify`], [`WalletDocument::encode_encrypted`],
//! [`WalletDocument::decode_encrypted`]) has no caller outside its tests until
//! the wallet is wired to it. Until then the file is plaintext and is protected
//! by filesystem permissions — `0600` on Unix, the user profile ACL on Windows.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ed25519_dalek::SigningKey;
use rand_core::RngCore;
use zeroize::{Zeroize, Zeroizing};

use crate::authorization::pubkey_hash;
use crate::econ_address::{Address, AddressNetwork};
use crate::proc_lock::{LockError, LockProbe, ProcessLock};

/// File magic.
pub const STORE_MAGIC: [u8; 4] = *b"VWLT";
/// The format version this build writes and accepts.
pub const STORE_VERSION: u32 = 1;
/// Domain tag for the trailing integrity digest.
const TAG_STORE: &[u8] = b"Veltris/wallet-store/1";
/// Maximum accepted wallet-file size (a large keyring is still far below this).
pub const MAX_WALLET_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum label length in bytes.
pub const MAX_LABEL_BYTES: usize = 128;
/// Name of the lock file guarding a wallet file.
pub const WALLET_LOCK_SUFFIX: &str = ".lock";

const HEADER_LEN: usize = 4 + 4 + 1 + 1 + 2 + 4 + 8 + 4;
const INTEGRITY_LEN: usize = 32;
/// `magic ‖ version ‖ network ‖ flags ‖ reserved ‖ chain_id`: the part of the
/// header both forms share.
const PREFIX_LEN: usize = 4 + 4 + 1 + 1 + 2 + 4;
/// `birth_height ‖ key_count`, the start of the payload.
const PAYLOAD_FIXED_LEN: usize = 8 + 4;
/// One key record without its label.
const RECORD_FIXED_LEN: usize = 1 + 32 + 32 + 32 + 4;

/// `flags` bit 0: the file is encrypted. No other bit is defined.
const FLAG_ENCRYPTED: u8 = 0x01;
/// The only encryption suite: Argon2id v0x13 (32-byte output) →
/// XChaCha20-Poly1305.
pub const SUITE_ARGON2ID_XCHACHA20POLY1305: u8 = 1;
/// Length of the encrypted header, which is also the AEAD associated data.
pub const ENC_HEADER_LEN: usize = PREFIX_LEN + 1 + 3 + 4 + 4 + 4 + SALT_LEN + NONCE_LEN + 4;
/// Argon2 salt length.
pub const SALT_LEN: usize = 16;
/// XChaCha20-Poly1305 nonce length.
pub const NONCE_LEN: usize = 24;
/// Poly1305 tag length.
const TAG_LEN: usize = 16;
/// Derived key length.
const KEY_LEN: usize = 32;
/// The smallest ciphertext: an empty keyring's payload plus the tag.
const MIN_CT_LEN: usize = PAYLOAD_FIXED_LEN + TAG_LEN;
/// The smallest encrypted file.
const ENC_MIN_FILE_LEN: usize = ENC_HEADER_LEN + MIN_CT_LEN + INTEGRITY_LEN;

const _: () = assert!(ENC_HEADER_LEN == 76);
const _: () = assert!(ENC_MIN_FILE_LEN == 136);

/// Argon2id parameters written into a new encrypted wallet (OPEN-1): RFC 9106's
/// second recommended setting, 64 MiB, three passes, four lanes.
pub const KDF_WRITER_DEFAULT: KdfParams = KdfParams {
    m_kib: 65_536,
    t: 3,
    p: 4,
};
/// The most memory, in KiB, a file may ask a derivation for (128 MiB).
pub const KDF_MAX_M_KIB: u32 = 131_072;
/// The most passes a file may ask for.
pub const KDF_MAX_T: u32 = 8;
/// The most lanes a file may ask for.
pub const KDF_MAX_P: u32 = 8;

const _: () = assert!(KDF_WRITER_DEFAULT.within_caps());

/// The longest passphrase accepted, in bytes. Longer input is refused, never
/// truncated.
pub const PASSPHRASE_MAX_BYTES: usize = 1024;
/// The shortest passphrase that unlocks an existing wallet.
pub const PASSPHRASE_MIN_UNLOCK_BYTES: usize = 1;
/// The shortest passphrase that may be set on a wallet.
pub const PASSPHRASE_MIN_SET_BYTES: usize = 12;

// ---------------------------------------------------------------------------
// Secret material
// ---------------------------------------------------------------------------

/// A 32-byte Ed25519 private key.
///
/// The bytes are zeroized on drop and **never** rendered: `Debug` prints a fixed
/// redaction, and there is no `Display`, no `Serialize`, and no accessor that
/// returns them as a string.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretKey {
    bytes: [u8; 32],
}

impl SecretKey {
    /// Wrap raw private-key bytes.
    pub fn from_bytes(bytes: [u8; 32]) -> SecretKey {
        SecretKey { bytes }
    }

    /// Copy a 32-byte private key straight from `src` into its wiping holder,
    /// with no intermediate array passed by value. (Moving the returned holder
    /// is still a compiler copy; see the design document §5.3.)
    fn from_slice(src: &[u8]) -> SecretKey {
        let mut key = SecretKey { bytes: [0u8; 32] };
        key.bytes.copy_from_slice(src);
        key
    }

    /// The Ed25519 signing key. Used only to sign; never logged.
    pub fn signing_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.bytes)
    }

    /// The corresponding public key.
    pub fn public_key(&self) -> [u8; 32] {
        self.signing_key().verifying_key().to_bytes()
    }

    /// The raw bytes, for writing an encrypted or permission-protected backup
    /// **only**. Callers must zeroize their copy; nothing in this crate prints it.
    pub fn expose_secret(&self) -> [u8; 32] {
        self.bytes
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

impl core::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SecretKey(<redacted>)")
    }
}

/// How a wallet key can be used. Ordered by capability, so a later import can
/// never downgrade an earlier one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum KeyKind {
    /// Only the address (`pkh`) is known: ownership can be detected, but no
    /// transaction can even be planned for it (the public key must be revealed at
    /// spend time and is not known).
    WatchOnlyAddress,
    /// The public key is known: spends can be planned but not signed.
    WatchOnlyPubkey,
    /// The private key is present; the wallet can sign.
    Spendable,
}

/// One wallet-owned key.
///
/// The **key identifier is the consensus `pkh`** — `BLAKE3("Veltris/pkh/1" ‖
/// pubkey)` — so it is deterministic, collision-resistant, and identical to what
/// an output locks to. No second identifier is invented. The public key is
/// optional because an address reveals only the `pkh`.
#[derive(Clone, PartialEq, Eq)]
pub struct WalletKey {
    /// The Ed25519 public key, when known.
    pub pubkey: Option<[u8; 32]>,
    /// The consensus public-key hash (the wallet key identifier).
    pub pkh: [u8; 32],
    /// A human label.
    pub label: String,
    secret: Option<SecretKey>,
}

impl WalletKey {
    /// A spendable key from its private bytes.
    pub fn from_secret(secret: SecretKey, label: String) -> WalletKey {
        let pubkey = secret.public_key();
        WalletKey {
            pkh: pubkey_hash(&pubkey),
            pubkey: Some(pubkey),
            label,
            secret: Some(secret),
        }
    }

    /// A watch-only key from a public key.
    pub fn watch_only(pubkey: [u8; 32], label: String) -> WalletKey {
        WalletKey {
            pkh: pubkey_hash(&pubkey),
            pubkey: Some(pubkey),
            label,
            secret: None,
        }
    }

    /// A watch-only entry from an address's `pkh` alone.
    pub fn watch_only_pkh(pkh: [u8; 32], label: String) -> WalletKey {
        WalletKey {
            pkh,
            pubkey: None,
            label,
            secret: None,
        }
    }

    /// What this key can do.
    pub fn kind(&self) -> KeyKind {
        match (&self.secret, &self.pubkey) {
            (Some(_), _) => KeyKind::Spendable,
            (None, Some(_)) => KeyKind::WatchOnlyPubkey,
            (None, None) => KeyKind::WatchOnlyAddress,
        }
    }

    /// Whether this key can sign.
    pub fn is_spendable(&self) -> bool {
        self.secret.is_some()
    }

    /// The private key, if this key is spendable.
    pub fn secret(&self) -> Option<&SecretKey> {
        self.secret.as_ref()
    }

    /// This key's address on `network`.
    pub fn address(&self, network: AddressNetwork) -> Address {
        Address::p2pkh(network, self.pkh)
    }
}

/// Redacted: prints the public identity and whether a secret is held, never the
/// secret itself.
impl core::fmt::Debug for WalletKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WalletKey")
            .field("pkh", &hex::encode(self.pkh))
            .field("pubkey", &self.pubkey.map(hex::encode))
            .field("kind", &self.kind())
            .field("label", &self.label)
            .field("secret", &"<redacted>")
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Keyring
// ---------------------------------------------------------------------------

/// The wallet's keys, ordered by `pkh` so every listing and every persisted file
/// is deterministic.
///
/// Two custodies, kept in two maps. **Persistent** keys are the wallet's own and
/// are what [`WalletDocument::encode`] writes. **Session** keys are secrets an
/// operator supplies at runtime — the faucet's key, read from its key file — and
/// live only in memory: nothing that persists a wallet ever reads them, so
/// saving, shutting down or exporting a backup cannot copy them to disk. Both are
/// used alike for ownership and signing while the process runs.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Keyring {
    keys: BTreeMap<[u8; 32], WalletKey>,
    session: BTreeMap<[u8; 32], WalletKey>,
}

impl Keyring {
    /// An empty keyring.
    pub fn new() -> Keyring {
        Keyring {
            keys: BTreeMap::new(),
            session: BTreeMap::new(),
        }
    }

    /// Generate a new key from the operating system CSPRNG.
    pub fn generate(&mut self, label: &str) -> [u8; 32] {
        let sk = SigningKey::generate(&mut rand_core::OsRng);
        let secret = SecretKey::from_bytes(sk.to_bytes());
        self.insert(WalletKey::from_secret(secret, label.to_string()))
    }

    /// Import an existing private key. Returns its `pkh`. Re-importing the same
    /// key is idempotent and never downgrades a spendable key to watch-only.
    pub fn import_secret(&mut self, bytes: [u8; 32], label: &str) -> [u8; 32] {
        let secret = SecretKey::from_bytes(bytes);
        self.insert(WalletKey::from_secret(secret, label.to_string()))
    }

    /// Import a watch-only public key. Returns its `pkh`.
    pub fn import_watch_only(&mut self, pubkey: [u8; 32], label: &str) -> [u8; 32] {
        self.insert(WalletKey::watch_only(pubkey, label.to_string()))
    }

    /// Watch an address by its `pkh` alone (no public key, so no spend can be
    /// planned for it — only ownership detection).
    pub fn import_watch_only_pkh(&mut self, pkh: [u8; 32], label: &str) -> [u8; 32] {
        self.insert(WalletKey::watch_only_pkh(pkh, label.to_string()))
    }

    /// Import a private key for this session only. Returns its `pkh`. It signs
    /// like any other key but is never persisted: it is held apart from the
    /// persistent keys, which are all a wallet file is ever written from. A
    /// persistent entry for the same key is left exactly as it is.
    pub fn import_session_secret(&mut self, bytes: [u8; 32], label: &str) -> [u8; 32] {
        let secret = SecretKey::from_bytes(bytes);
        let key = WalletKey::from_secret(secret, label.to_string());
        let pkh = key.pkh;
        self.session.insert(pkh, key);
        pkh
    }

    fn insert(&mut self, key: WalletKey) -> [u8; 32] {
        let pkh = key.pkh;
        match self.keys.get(&pkh) {
            // A later, weaker import never downgrades a stronger one: a private key
            // is not lost to a watch-only import of the same key.
            Some(existing) if existing.kind() > key.kind() => {}
            _ => {
                self.keys.insert(pkh, key);
            }
        }
        pkh
    }

    /// Whether `pkh` is wallet-owned, persistently or for this session.
    pub fn owns(&self, pkh: &[u8; 32]) -> bool {
        self.keys.contains_key(pkh) || self.session.contains_key(pkh)
    }

    /// The key for `pkh`, if owned: the stronger of its persistent and session
    /// entries, so a session secret signs for an address the wallet only watches.
    pub fn get(&self, pkh: &[u8; 32]) -> Option<&WalletKey> {
        match (self.keys.get(pkh), self.session.get(pkh)) {
            (Some(p), Some(s)) if s.kind() > p.kind() => Some(s),
            (Some(p), _) => Some(p),
            (None, s) => s,
        }
    }

    /// Whether `pkh` is held only for this session (it is never persisted).
    pub fn is_session_only(&self, pkh: &[u8; 32]) -> bool {
        self.session.contains_key(pkh) && !self.keys.contains_key(pkh)
    }

    /// The persistent keys alone, ordered by `pkh`: exactly what a wallet file
    /// holds.
    pub fn persistent_keys(&self) -> impl Iterator<Item = &WalletKey> {
        self.keys.values()
    }

    /// The number of persistent keys.
    pub fn persistent_len(&self) -> usize {
        self.keys.len()
    }

    /// This keyring without its session keys.
    pub fn persistent_only(&self) -> Keyring {
        Keyring {
            keys: self.keys.clone(),
            session: BTreeMap::new(),
        }
    }

    /// Every key, persistent and session, ordered by `pkh`; one entry per key
    /// (as [`Keyring::get`] resolves it).
    pub fn keys(&self) -> impl Iterator<Item = &WalletKey> {
        self.pkhs()
            .into_iter()
            .filter_map(|pkh| self.get(&pkh))
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// The number of keys, persistent and session.
    pub fn len(&self) -> usize {
        self.keys.len()
            + self
                .session
                .keys()
                .filter(|p| !self.keys.contains_key(*p))
                .count()
    }

    /// Whether the keyring holds no keys.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.session.is_empty()
    }

    /// Every owned `pkh`, persistent and session, ordered.
    pub fn pkhs(&self) -> Vec<[u8; 32]> {
        let mut all: Vec<[u8; 32]> = self
            .keys
            .keys()
            .chain(self.session.keys())
            .copied()
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// Redacted: counts, never contents.
impl core::fmt::Debug for Keyring {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let spendable = self.keys.values().filter(|k| k.is_spendable()).count();
        f.debug_struct("Keyring")
            .field("keys", &self.keys.len())
            .field("spendable", &spendable)
            .field("session", &self.session.len())
            .field("secrets", &"<redacted>")
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a wallet-store operation failed. Every failure class is distinct, and no
/// variant can carry key material.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WalletStoreError {
    /// An I/O failure (the message never contains key material).
    Io(String),
    /// The file does not begin with [`STORE_MAGIC`].
    BadMagic,
    /// The file's format version is not one this build understands.
    UnsupportedVersion {
        /// The version in the file.
        got: u32,
        /// The version this build writes.
        expected: u32,
    },
    /// The file belongs to a different network.
    WrongNetwork {
        /// The network required.
        expected: AddressNetwork,
        /// The network in the file.
        got: AddressNetwork,
    },
    /// The file belongs to a different sighash chain.
    WrongChainId {
        /// The chain id required.
        expected: u32,
        /// The chain id in the file.
        got: u32,
    },
    /// The integrity digest or an internal field is inconsistent.
    Corrupt(String),
    /// The file ended before the format did.
    Truncated {
        /// Bytes needed at that point.
        needed: usize,
        /// Bytes available.
        available: usize,
    },
    /// The file is larger than [`MAX_WALLET_FILE_BYTES`].
    TooLarge {
        /// The size found.
        got: u64,
        /// The maximum accepted.
        max: u64,
    },
    /// Another process (or another handle) holds the wallet lock. **Confirmed
    /// contention**: the lock exists and someone else has it.
    LockContention(String),
    /// The wallet lock could not be probed — a directory that could not be
    /// created, a read-only filesystem, a permission problem.
    ///
    /// Added 2026-12-02 (Codex finding C1). This used to arrive as
    /// [`WalletStoreError::LockContention`], so "I could not ask whether
    /// anything holds the wallet" was reported as "something holds the
    /// wallet". **It is not evidence that another process is running.**
    LockProbeFailed(String),
    /// The file is encrypted, and it was given to the plaintext decoder or no
    /// unlock secret was supplied. It is never read as plaintext.
    Encrypted,
    /// The file did not authenticate: a wrong passphrase, or a modified file.
    /// The two cannot be told apart, and this error does not pretend to.
    BadPassword,
    /// A plaintext wallet was given where an encrypted one is required. It is
    /// not opened as plaintext by that path.
    NotEncrypted,
    /// The file names an encryption suite this build does not implement.
    UnsupportedEncryption {
        /// The suite byte in the file.
        suite: u8,
    },
    /// A passphrase outside the accepted length, in bytes. Carries the bounds,
    /// never the input.
    PassphraseLength {
        /// The shortest accepted.
        min: usize,
        /// The longest accepted.
        max: usize,
    },
    /// The memory for key derivation could not be reserved.
    OutOfMemory,
    /// The file about to become the wallet could not be shown to be readable
    /// only by this account, so **nothing was written**: the existing wallet
    /// is untouched and the staged temporary file was removed.
    ///
    /// Added 2026-12-02 (Codex finding B5). This condition used to print a
    /// warning after the wallet had already been replaced.
    NotPrivate {
        /// Which fact failed, in the words
        /// `win_private::require_owner_only` uses.
        reason: String,
    },
    /// The wallet **was written and is in place**, and its permissions could
    /// not be confirmed at its final path afterwards.
    ///
    /// Distinct from [`WalletStoreError::NotPrivate`] on purpose: the keys are
    /// saved, so a caller must not retry or restore a backup. What is
    /// unestablished is confidentiality, not durability.
    WrittenButNotConfirmedPrivate {
        /// The wallet's path.
        path: String,
        /// Which fact failed.
        reason: String,
    },
}

impl core::fmt::Display for WalletStoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for WalletStoreError {}

fn io<E: core::fmt::Display>(e: E) -> WalletStoreError {
    WalletStoreError::Io(e.to_string())
}

// ---------------------------------------------------------------------------
// Lock
// ---------------------------------------------------------------------------

/// An exclusive lock over one wallet file, held by the operating system on both
/// platforms — see [`crate::proc_lock`]. A distinct lock file, so a wallet never
/// contends with a node data directory.
///
/// IT CARRIES THE FILE IT GUARDS, AND THAT IS WHAT MAKES IT A CAPABILITY.
/// CYCLE 21, PRIORITY 6. [`save`] and [`save_encrypted`] took a bare `&Path`
/// and no lock, so "a wallet file is written only by a caller holding its
/// lock" rested on every caller choosing to hold one -- and
/// `Wallet::export_backup` wrote a complete wallet file to an ARBITRARY
/// destination while holding only its own path's lock.
///
/// WHY THE PATH IS HERE RATHER THAN COMPARED. The obvious narrowing is to let
/// the writer check the path it was handed against the path the lock guards.
/// That would be the wrong instrument: `C:\w\wallet.vwlt`,
/// `C:\w\.\wallet.vwlt`, another letter case, a junction and a symlink all
/// name ONE file while comparing unequal, and `canonicalize` fails on a file
/// that does not exist yet -- which is exactly a first save. So the writers
/// take the LOCK and write where the lock points. There is no path left to
/// compare and therefore no spelling to get wrong. See `evidence/174`.
#[derive(Debug)]
pub struct WalletLock {
    _inner: ProcessLock,
    /// The wallet file this lock guards, as the caller named it when
    /// acquiring. The lock file is this with [`WALLET_LOCK_SUFFIX`] appended.
    wallet: PathBuf,
}

/// What a wallet-lock probe established — three outcomes, not two.
///
/// WHY THIS TYPE EXISTS (Codex Phase C, added 2026-12-02). `ProcessLock`
/// already distinguishes `LockError::Contention` from `LockError::Io`, and its
/// own documentation names what `Io` means: "a missing parent that could not
/// be created, a read-only filesystem, a permission problem." `WalletLock::
/// acquire` then mapped BOTH to `WalletStoreError::LockContention`, and its
/// callers reduced that to `.is_err()`. So a probe that FAILED and a probe
/// that found the lock HELD were indistinguishable, and "I could not ask"
/// became "a node is running".
///
/// A failed probe is not evidence either way, and this type has no variant
/// that says it is.
#[derive(Debug)]
pub enum WalletLockState {
    /// The lock was free: this process took it and released it. Nothing holds
    /// this directory's wallet.
    Available,
    /// Another process holds it — confirmed contention. `holder` is the pid
    /// recorded in the lock file where the platform permits reading it; it is
    /// a hint for a human and never a decision input (G-7).
    ///
    /// WHAT THIS DOES NOT SAY: who the holder is. A node holds its wallet for
    /// as long as it runs, and so do `wallet encrypt`, `wallet decrypt` and
    /// the `econ-ops` commands. Contention alone does not identify a node.
    Held {
        /// The pid in the lock file, when readable.
        holder: Option<u32>,
    },
    /// The lock could not be probed at all. **This says nothing about whether
    /// a node is running**, and no caller may read it as though it did.
    ProbeFailed {
        /// Why the probe failed, in the operating system's words.
        reason: String,
    },
}

impl WalletLock {
    /// The wallet file this lock guards.
    ///
    /// [`save`] and [`save_encrypted`] write HERE and nowhere else, which is
    /// what makes holding the lock and naming the destination one act rather
    /// than two that can disagree.
    pub fn wallet_path(&self) -> &Path {
        &self.wallet
    }

    /// Acquire the lock for `wallet_path`.
    pub fn acquire(wallet_path: &Path) -> Result<WalletLock, WalletStoreError> {
        let mut name = wallet_path.as_os_str().to_os_string();
        name.push(WALLET_LOCK_SUFFIX);
        let path = PathBuf::from(name);

        match ProcessLock::acquire(&path) {
            Ok(inner) => Ok(WalletLock {
                _inner: inner,
                wallet: wallet_path.to_path_buf(),
            }),
            // Named for the wallet, not the lock file: the wallet is what the
            // caller asked for and what an operator recognises.
            Err(LockError::Contention { holder, .. }) => {
                Err(WalletStoreError::LockContention(match holder {
                    Some(pid) => format!(
                        "another process is using {} (pid {pid})",
                        wallet_path.display()
                    ),
                    None => format!("another process is using {}", wallet_path.display()),
                }))
            }
            // NOT `LockContention` ANY MORE. This is the probe failing, which
            // is a different fact with a different remedy, and collapsing the
            // two is Codex finding C1.
            Err(e) => Err(WalletStoreError::LockProbeFailed(e.to_string())),
        }
    }

    /// Take the lock and release it at once, reporting which of the three
    /// outcomes occurred.
    ///
    /// The wallet file itself is never opened. Callers that need to know
    /// whether a NODE is running must go on to ask it — see
    /// `econ_node_cli::node_presence`; contention on its own does not identify
    /// the holder.
    pub fn probe(wallet_path: &Path) -> WalletLockState {
        let mut name = wallet_path.as_os_str().to_os_string();
        name.push(WALLET_LOCK_SUFFIX);
        let path = PathBuf::from(name);
        // NON-CREATING, AND IT NO LONGER TAKES THE LOCK (cycle 15, Priority 3).
        //
        // This was `ProcessLock::acquire` followed by `drop`, which did two
        // things a probe must not: `create_dir_all(parent)` built the data
        // directory tree, and `share_mode(0)` excluded every other process for
        // as long as the handle lived -- including a node that was starting.
        // Both are now gone; see `ProcessLock::probe_existing`.
        match ProcessLock::probe_existing(&path) {
            // NOTHING HOLDS IT, by either route. A lock file that does not
            // exist cannot be held, and saying so costs nothing; the old code
            // reached the same answer by CREATING the file.
            LockProbe::Free | LockProbe::Absent => WalletLockState::Available,
            LockProbe::Held { holder } => WalletLockState::Held { holder },
            // NOT `Available`. A directory that is not there is not a wallet
            // nobody is using -- it is a question that could not be asked, and
            // `WalletLockState` has a variant that says exactly that. This is
            // also the "directory disappears after the configuration was
            // loaded" case the directive asks be tested: the answer is this,
            // and not a freshly created directory.
            LockProbe::DirectoryMissing => WalletLockState::ProbeFailed {
                reason: format!(
                    "{} is not there, so nothing in it could be asked about",
                    path.parent().unwrap_or(&path).display()
                ),
            },
            LockProbe::Failed { reason } => WalletLockState::ProbeFailed { reason },
        }
    }
}

// ---------------------------------------------------------------------------
// The stored document
// ---------------------------------------------------------------------------

/// Everything a wallet file holds: its identity and its keys. Wallet *state*
/// (balances, UTXOs, history) is never stored — it is always re-derived from the
/// active chain, so a stale file can never contradict consensus.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WalletDocument {
    /// The network this wallet's addresses and keys belong to.
    pub network: AddressNetwork,
    /// The sighash chain id this wallet signs for.
    pub chain_id: u32,
    /// The height a rescan may start from.
    pub birth_height: u64,
    /// The keys (redacted in `Debug`).
    pub keyring: Keyring,
}

impl WalletDocument {
    /// Serialize to the canonical plaintext byte form (deterministic: keys in
    /// `pkh` order).
    pub fn encode(&self) -> Vec<u8> {
        // Persistent keys only: a session key is never written (see `Keyring`).
        let mut buf = Vec::with_capacity(PREFIX_LEN + self.payload_len() + INTEGRITY_LEN);
        buf.extend_from_slice(&STORE_MAGIC);
        buf.extend_from_slice(&STORE_VERSION.to_le_bytes());
        buf.push(self.network.to_byte());
        buf.push(0u8); // flags: plaintext
        buf.extend_from_slice(&[0u8, 0u8]); // reserved
        buf.extend_from_slice(&self.chain_id.to_le_bytes());
        self.write_payload(&mut buf);
        let digest = integrity(&buf);
        buf.extend_from_slice(&digest);
        buf
    }

    /// Serialize to the encrypted form under `cipher`, with a fresh nonce from
    /// the operating system's random source. The payload is built from the
    /// persistent keys only, exactly as [`WalletDocument::encode`]'s is.
    pub fn encode_encrypted(&self, cipher: &WalletCipher) -> Result<Vec<u8>, WalletStoreError> {
        // Room for the tag, so it is encrypted where it was written.
        let mut payload = Zeroizing::new(Vec::with_capacity(self.payload_len() + TAG_LEN));
        self.write_payload(&mut payload);
        seal_in_place(self.network, self.chain_id, cipher, payload)
    }

    /// The exact length of [`WalletDocument::write_payload`]'s output.
    fn payload_len(&self) -> usize {
        PAYLOAD_FIXED_LEN
            + self
                .keyring
                .persistent_keys()
                .map(|k| RECORD_FIXED_LEN + k.label.len().min(MAX_LABEL_BYTES))
                .sum::<usize>()
    }

    /// `birth_height ‖ key_count ‖ records`: the part of the file that is the
    /// AEAD payload in the encrypted form. Persistent keys only.
    fn write_payload(&self, buf: &mut Vec<u8>) {
        buf.extend_from_slice(&self.birth_height.to_le_bytes());
        buf.extend_from_slice(&(self.keyring.persistent_len() as u32).to_le_bytes());
        for key in self.keyring.persistent_keys() {
            match key.kind() {
                KeyKind::Spendable => {
                    buf.push(0u8);
                    let mut raw = key
                        .secret()
                        .expect("a spendable key holds its secret")
                        .expose_secret();
                    buf.extend_from_slice(&raw);
                    raw.zeroize();
                }
                KeyKind::WatchOnlyPubkey => {
                    buf.push(1u8);
                    buf.extend_from_slice(&[0u8; 32]);
                }
                KeyKind::WatchOnlyAddress => {
                    buf.push(2u8);
                    buf.extend_from_slice(&[0u8; 32]);
                }
            }
            buf.extend_from_slice(&key.pubkey.unwrap_or([0u8; 32]));
            buf.extend_from_slice(&key.pkh);
            let label = key.label.as_bytes();
            let label = &label[..label.len().min(MAX_LABEL_BYTES)];
            buf.extend_from_slice(&(label.len() as u32).to_le_bytes());
            buf.extend_from_slice(label);
        }
    }

    /// Parse the canonical plaintext byte form. Never panics on hostile input.
    /// An encrypted file is refused with [`WalletStoreError::Encrypted`].
    pub fn decode(bytes: &[u8]) -> Result<WalletDocument, WalletStoreError> {
        if bytes.len() < HEADER_LEN + INTEGRITY_LEN {
            return Err(WalletStoreError::Truncated {
                needed: HEADER_LEN + INTEGRITY_LEN,
                available: bytes.len(),
            });
        }
        if bytes[0..4] != STORE_MAGIC {
            return Err(WalletStoreError::BadMagic);
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != STORE_VERSION {
            return Err(WalletStoreError::UnsupportedVersion {
                got: version,
                expected: STORE_VERSION,
            });
        }
        // Integrity before interpretation: a corrupt file is never partly trusted.
        let split = bytes.len() - INTEGRITY_LEN;
        if integrity(&bytes[..split]) != bytes[split..] {
            return Err(WalletStoreError::Corrupt("integrity check failed".into()));
        }
        let network = AddressNetwork::from_byte(bytes[8])
            .ok_or_else(|| WalletStoreError::Corrupt(format!("unknown network {}", bytes[8])))?;
        let flags = bytes[9];
        if flags & FLAG_ENCRYPTED != 0 {
            return Err(WalletStoreError::Encrypted);
        }
        if flags != 0 || bytes[10] != 0 || bytes[11] != 0 {
            return Err(WalletStoreError::Corrupt(
                "reserved bytes are not zero".into(),
            ));
        }
        let chain_id = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
        let (birth_height, keyring) = parse_payload(bytes, PREFIX_LEN, split)?;
        Ok(WalletDocument {
            network,
            chain_id,
            birth_height,
            keyring,
        })
    }

    /// Parse the encrypted form, requiring it to belong to `network` and
    /// `chain_id`, and return the document together with the cipher it was
    /// opened with (for later saves).
    ///
    /// Every check that needs no secret — size, framing, network, chain,
    /// suite, ciphertext length, and the Argon2 parameters against the decoder
    /// caps — runs before any key-derivation memory is reserved. The payload is
    /// parsed only after the AEAD tag verifies.
    pub fn decode_encrypted(
        bytes: &[u8],
        network: AddressNetwork,
        chain_id: u32,
        passphrase: &Passphrase,
    ) -> Result<(WalletDocument, WalletCipher), WalletStoreError> {
        let header = encrypted_header(bytes, network, chain_id)?;
        let cipher = WalletCipher::derive(passphrase, header.salt, header.kdf)?;
        let doc = open_sealed(bytes, &header, &cipher)?;
        Ok((doc, cipher))
    }

    /// [`WalletDocument::decode_encrypted`] with a key already derived, as a
    /// wallet that is open holds one. A file written under another salt or
    /// other parameters cannot have been written with this key, and is refused
    /// as not authenticating.
    pub fn decode_encrypted_with(
        bytes: &[u8],
        network: AddressNetwork,
        chain_id: u32,
        cipher: &WalletCipher,
    ) -> Result<WalletDocument, WalletStoreError> {
        let header = encrypted_header(bytes, network, chain_id)?;
        if header.salt != cipher.salt || header.kdf != cipher.kdf {
            return Err(WalletStoreError::BadPassword);
        }
        open_sealed(bytes, &header, cipher)
    }
}

/// `TAG_STORE ‖ bytes`, the trailing integrity digest of both forms.
fn integrity(bytes: &[u8]) -> [u8; INTEGRITY_LEN] {
    let mut h = blake3::Hasher::new();
    h.update(TAG_STORE);
    h.update(bytes);
    *h.finalize().as_bytes()
}

/// Parse `birth_height ‖ key_count ‖ records` from `bytes[start..end]`, which
/// must be consumed exactly. Offsets in errors are positions in `bytes`, so the
/// plaintext decoder reports exactly what it always has. Every early return
/// wipes the secret it was reading.
fn parse_payload(
    bytes: &[u8],
    start: usize,
    end: usize,
) -> Result<(u64, Keyring), WalletStoreError> {
    let need = |off: usize, n: usize| -> Result<(), WalletStoreError> {
        if off + n > end {
            Err(WalletStoreError::Truncated {
                needed: off + n,
                available: end,
            })
        } else {
            Ok(())
        }
    };
    need(start, PAYLOAD_FIXED_LEN)?;
    let birth_height = u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap());
    let key_count = u32::from_le_bytes(bytes[start + 8..start + 12].try_into().unwrap()) as usize;

    let mut keyring = Keyring::new();
    let mut off = start + PAYLOAD_FIXED_LEN;
    for _ in 0..key_count {
        need(off, RECORD_FIXED_LEN)?;
        let kind = bytes[off];
        off += 1;
        // The secret is read only for a spendable record, directly into its
        // holder; it is never copied out into a temporary.
        let secret_at = off;
        off += 32;
        let mut pubkey = [0u8; 32];
        pubkey.copy_from_slice(&bytes[off..off + 32]);
        off += 32;
        let mut pkh = [0u8; 32];
        pkh.copy_from_slice(&bytes[off..off + 32]);
        off += 32;
        let label_len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        if label_len > MAX_LABEL_BYTES {
            return Err(WalletStoreError::Corrupt(format!(
                "label of {label_len} bytes exceeds {MAX_LABEL_BYTES}"
            )));
        }
        need(off, label_len)?;
        let label = String::from_utf8(bytes[off..off + label_len].to_vec())
            .map_err(|_| WalletStoreError::Corrupt("label is not valid UTF-8".into()))?;
        off += label_len;
        match kind {
            0 => {
                let secret = SecretKey::from_slice(&bytes[secret_at..secret_at + 32]);
                // The stored public key must match the stored secret, or the file
                // has been tampered with.
                if secret.public_key() != pubkey {
                    return Err(WalletStoreError::Corrupt(
                        "stored public key does not match its private key".into(),
                    ));
                }
                let key = WalletKey::from_secret(secret, label);
                if key.pkh != pkh {
                    return Err(WalletStoreError::Corrupt(
                        "stored pkh does not match its public key".into(),
                    ));
                }
                keyring.insert(key);
            }
            1 => {
                let key = WalletKey::watch_only(pubkey, label);
                if key.pkh != pkh {
                    return Err(WalletStoreError::Corrupt(
                        "stored pkh does not match its public key".into(),
                    ));
                }
                keyring.insert(key);
            }
            2 => {
                if pubkey != [0u8; 32] {
                    return Err(WalletStoreError::Corrupt(
                        "watch-only-address key carries a public key".into(),
                    ));
                }
                keyring.insert(WalletKey::watch_only_pkh(pkh, label));
            }
            other => {
                return Err(WalletStoreError::Corrupt(format!(
                    "unknown key kind {other}"
                )));
            }
        }
    }
    if off != end {
        return Err(WalletStoreError::Corrupt(format!(
            "{} trailing bytes after {key_count} keys",
            end - off
        )));
    }
    Ok((birth_height, keyring))
}

// ---------------------------------------------------------------------------
// Encryption (M-13)
// ---------------------------------------------------------------------------

/// Argon2id cost parameters, as an encrypted wallet's header stores them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KdfParams {
    /// Memory, in KiB.
    pub m_kib: u32,
    /// Passes.
    pub t: u32,
    /// Lanes.
    pub p: u32,
}

impl KdfParams {
    /// Whether these parameters are valid for Argon2 (`t ≥ 1`, `p ≥ 1`,
    /// `m ≥ 8·p`) and within this build's decoder caps. Computed in `u64`, so
    /// no `u32` field can overflow it.
    pub const fn within_caps(&self) -> bool {
        self.t >= 1
            && self.t <= KDF_MAX_T
            && self.p >= 1
            && self.p <= KDF_MAX_P
            && (self.p as u64) * 8 <= self.m_kib as u64
            && self.m_kib <= KDF_MAX_M_KIB
    }

    /// The Argon2 parameters, refused before any allocation when outside the
    /// caps or rejected by Argon2 itself.
    fn argon2_params(&self) -> Result<Params, WalletStoreError> {
        if !self.within_caps() {
            return Err(params_out_of_range());
        }
        Params::new(self.m_kib, self.t, self.p, Some(KEY_LEN)).map_err(|_| params_out_of_range())
    }
}

fn params_out_of_range() -> WalletStoreError {
    WalletStoreError::Corrupt("encryption parameters out of range".into())
}

/// A wallet passphrase: raw bytes, held in memory that is wiped on drop, never
/// cloned and never rendered.
///
/// The two constructors carry the two length rules: a passphrase being set must
/// be at least [`PASSPHRASE_MIN_SET_BYTES`]; one that unlocks an existing wallet
/// need only be non-empty. Both refuse more than [`PASSPHRASE_MAX_BYTES`]
/// rather than truncate.
pub struct Passphrase {
    bytes: Zeroizing<Vec<u8>>,
}

impl Passphrase {
    /// A passphrase to unlock an existing wallet: 1–1,024 bytes.
    pub fn for_unlock(bytes: Vec<u8>) -> Result<Passphrase, WalletStoreError> {
        Passphrase::bounded(bytes, PASSPHRASE_MIN_UNLOCK_BYTES)
    }

    /// A passphrase to set on a wallet: 12–1,024 bytes.
    pub fn for_setting(bytes: Vec<u8>) -> Result<Passphrase, WalletStoreError> {
        Passphrase::bounded(bytes, PASSPHRASE_MIN_SET_BYTES)
    }

    fn bounded(bytes: Vec<u8>, min: usize) -> Result<Passphrase, WalletStoreError> {
        // Owned by the wiping holder before anything can return.
        let bytes = Zeroizing::new(bytes);
        if bytes.len() < min || bytes.len() > PASSPHRASE_MAX_BYTES {
            return Err(WalletStoreError::PassphraseLength {
                min,
                max: PASSPHRASE_MAX_BYTES,
            });
        }
        Ok(Passphrase { bytes })
    }

    /// Whether this passphrase meets the setting minimum, whichever
    /// constructor produced it — so a caller can refuse before writing
    /// anything, rather than after.
    pub fn meets_setting_minimum(&self) -> bool {
        self.bytes.len() >= PASSPHRASE_MIN_SET_BYTES
    }

    fn expose(&self) -> &[u8] {
        &self.bytes
    }
}

impl core::fmt::Debug for Passphrase {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Passphrase(<redacted>)")
    }
}

/// Test-only: how many key derivations this thread has started, so a test can
/// prove an open derives exactly once. Not compiled into any shipped build.
#[cfg(test)]
pub(crate) mod kdf_test_seam {
    use std::cell::Cell;

    thread_local! {
        static DERIVATIONS: Cell<u64> = const { Cell::new(0) };
    }

    pub(super) fn count() {
        DERIVATIONS.with(|c| c.set(c.get() + 1));
    }

    /// Derivations started on this thread so far.
    pub(crate) fn derivations() -> u64 {
        DERIVATIONS.with(|c| c.get())
    }

    /// What one derivation's caller-owned Argon2 memory looked like.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(crate) struct Wipe {
        /// Blocks in the working memory.
        pub(crate) blocks: usize,
        /// Whether Argon2 had written to it (any non-zero byte) before the wipe.
        pub(crate) used: bool,
        /// Whether every byte was zero after the wipe.
        pub(crate) zero_after: bool,
    }

    thread_local! {
        static WIPES: std::cell::RefCell<Vec<Wipe>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    fn bytes(m: &[argon2::Block]) -> &[u8] {
        // SAFETY: a `Block` is a 1 KiB array of `u64` (`repr(align(64))`, no
        // padding), so its memory is `size_of_val` initialised bytes.
        unsafe { std::slice::from_raw_parts(m.as_ptr().cast::<u8>(), std::mem::size_of_val(m)) }
    }

    /// Take the working memory at the end of a derivation, wipe it with the
    /// very call `Zeroizing`'s drop makes (`Zeroize::zeroize` on the boxed
    /// blocks), and record whether it was used and is now all zero. It is
    /// then dropped, as in production.
    pub(super) fn observe_wipe(mut memory: zeroize::Zeroizing<Box<[argon2::Block]>>) {
        use zeroize::Zeroize;
        let used = bytes(&memory).iter().any(|&b| b != 0);
        memory.zeroize();
        let zero_after = bytes(&memory).iter().all(|&b| b == 0);
        let blocks = memory.len();
        WIPES.with(|w| {
            w.borrow_mut().push(Wipe {
                blocks,
                used,
                zero_after,
            })
        });
    }

    /// The wipes recorded on this thread since the last call.
    pub(crate) fn take_wipes() -> Vec<Wipe> {
        WIPES.with(|w| std::mem::take(&mut *w.borrow_mut()))
    }
}

/// The key an encrypted wallet is sealed with, and the salt and parameters it
/// was derived from — everything a later save needs, and nothing more. The
/// passphrase is not kept. The key is wiped on drop; the type is never cloned
/// and never rendered.
pub struct WalletCipher {
    key: Zeroizing<[u8; KEY_LEN]>,
    salt: [u8; SALT_LEN],
    kdf: KdfParams,
}

impl WalletCipher {
    /// A cipher for a newly encrypted wallet: a fresh salt from the operating
    /// system's random source and this build's writer-default parameters.
    pub fn create(passphrase: &Passphrase) -> Result<WalletCipher, WalletStoreError> {
        // A passphrase being set must meet the setting minimum, whichever
        // constructor produced it.
        if passphrase.expose().len() < PASSPHRASE_MIN_SET_BYTES {
            return Err(WalletStoreError::PassphraseLength {
                min: PASSPHRASE_MIN_SET_BYTES,
                max: PASSPHRASE_MAX_BYTES,
            });
        }
        let mut salt = [0u8; SALT_LEN];
        fill_random(&mut salt)?;
        WalletCipher::derive(passphrase, salt, KDF_WRITER_DEFAULT)
    }

    /// Derive the key for `salt` and `kdf`.
    ///
    /// Parameters are checked against the caps and by Argon2 before anything is
    /// allocated. Argon2 runs in memory this function owns, reserved fallibly
    /// and wiped when it is dropped — on success, on an error return, and on
    /// unwind — because the crate frees the memory it allocates for itself
    /// without wiping it.
    pub(crate) fn derive(
        passphrase: &Passphrase,
        salt: [u8; SALT_LEN],
        kdf: KdfParams,
    ) -> Result<WalletCipher, WalletStoreError> {
        #[cfg(test)]
        kdf_test_seam::count();
        let params = kdf.argon2_params()?;
        let blocks = params.block_count();
        if blocks > KDF_MAX_M_KIB as usize || blocks.checked_mul(Block::SIZE).is_none() {
            return Err(params_out_of_range());
        }
        let mut memory: Vec<Block> = Vec::new();
        memory
            .try_reserve_exact(blocks)
            .map_err(|_| WalletStoreError::OutOfMemory)?;
        memory.resize(blocks, Block::default());
        let mut memory: Zeroizing<Box<[Block]>> = Zeroizing::new(memory.into_boxed_slice());
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(
                passphrase.expose(),
                &salt,
                &mut key[..],
                &mut memory[..],
            )
            .map_err(|_| WalletStoreError::Corrupt("key derivation failed".into()))?;
        // Test builds only: hand the working memory to the observer, which
        // wipes it exactly as `Zeroizing`'s drop would and records what it saw.
        // Release builds drop it here, unchanged.
        #[cfg(test)]
        kdf_test_seam::observe_wipe(memory);
        Ok(WalletCipher { key, salt, kdf })
    }

    /// The parameters the key was derived with.
    pub fn kdf(&self) -> KdfParams {
        self.kdf
    }

    /// The salt the key was derived with (public: it is in the file).
    pub fn salt(&self) -> [u8; SALT_LEN] {
        self.salt
    }

    /// The AEAD instance; it wipes its own copy of the key on drop.
    fn aead(&self) -> Result<XChaCha20Poly1305, WalletStoreError> {
        XChaCha20Poly1305::new_from_slice(&self.key[..])
            .map_err(|_| WalletStoreError::Corrupt("bad key length".into()))
    }
}

impl core::fmt::Debug for WalletCipher {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WalletCipher")
            .field("kdf", &self.kdf)
            .field("key", &"<redacted>")
            .finish()
    }
}

/// Fill `buf` from the operating system's random source — the `OsRng` key
/// generation already uses.
fn fill_random(buf: &mut [u8]) -> Result<(), WalletStoreError> {
    rand_core::OsRng
        .try_fill_bytes(buf)
        .map_err(|_| WalletStoreError::Io("the operating system's random source failed".into()))
}

/// Which form a wallet file is in, judged from its public framing alone.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FileState {
    /// The v1 plaintext form.
    Plaintext,
    /// The encrypted form, with its public header.
    Encrypted(EncryptedHeader),
}

/// The public header of an encrypted wallet: nothing in it is secret.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EncryptedHeader {
    /// The network the wallet belongs to.
    pub network: AddressNetwork,
    /// The sighash chain id it signs for.
    pub chain_id: u32,
    /// The Argon2 parameters, already checked against the caps.
    pub kdf: KdfParams,
    /// The Argon2 salt.
    pub salt: [u8; SALT_LEN],
    /// The XChaCha20 nonce of this write.
    pub nonce: [u8; NONCE_LEN],
    /// The ciphertext length, tag included.
    pub ct_len: u32,
}

/// Classify a wallet file from its public framing, without any secret and
/// without key derivation: size, magic, version, the BLAKE3 trailer, network,
/// flags and reserved bytes, and — for the encrypted form — suite, ciphertext
/// length and Argon2 parameters against the decoder caps. A plaintext file's
/// keys are not parsed here; [`WalletDocument::decode`] does that.
pub fn classify(bytes: &[u8]) -> Result<FileState, WalletStoreError> {
    classify_for(bytes, None)
}

fn classify_for(
    bytes: &[u8],
    expected: Option<(AddressNetwork, u32)>,
) -> Result<FileState, WalletStoreError> {
    if bytes.len() as u64 > MAX_WALLET_FILE_BYTES {
        return Err(WalletStoreError::TooLarge {
            got: bytes.len() as u64,
            max: MAX_WALLET_FILE_BYTES,
        });
    }
    if bytes.len() < HEADER_LEN + INTEGRITY_LEN {
        return Err(WalletStoreError::Truncated {
            needed: HEADER_LEN + INTEGRITY_LEN,
            available: bytes.len(),
        });
    }
    if bytes[0..4] != STORE_MAGIC {
        return Err(WalletStoreError::BadMagic);
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != STORE_VERSION {
        return Err(WalletStoreError::UnsupportedVersion {
            got: version,
            expected: STORE_VERSION,
        });
    }
    let split = bytes.len() - INTEGRITY_LEN;
    if integrity(&bytes[..split]) != bytes[split..] {
        return Err(WalletStoreError::Corrupt("integrity check failed".into()));
    }
    let network = AddressNetwork::from_byte(bytes[8])
        .ok_or_else(|| WalletStoreError::Corrupt(format!("unknown network {}", bytes[8])))?;
    let flags = bytes[9];
    if flags & !FLAG_ENCRYPTED != 0 {
        return Err(WalletStoreError::Corrupt("unknown flag bits".into()));
    }
    if bytes[10] != 0 || bytes[11] != 0 {
        return Err(WalletStoreError::Corrupt(
            "reserved bytes are not zero".into(),
        ));
    }
    let chain_id = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    if let Some((want_network, want_chain)) = expected {
        if network != want_network {
            return Err(WalletStoreError::WrongNetwork {
                expected: want_network,
                got: network,
            });
        }
        if chain_id != want_chain {
            return Err(WalletStoreError::WrongChainId {
                expected: want_chain,
                got: chain_id,
            });
        }
    }
    if flags & FLAG_ENCRYPTED == 0 {
        return Ok(FileState::Plaintext);
    }
    if bytes.len() < ENC_MIN_FILE_LEN {
        return Err(WalletStoreError::Truncated {
            needed: ENC_MIN_FILE_LEN,
            available: bytes.len(),
        });
    }
    let suite = bytes[16];
    if suite != SUITE_ARGON2ID_XCHACHA20POLY1305 {
        return Err(WalletStoreError::UnsupportedEncryption { suite });
    }
    if bytes[17..20] != [0u8; 3] {
        return Err(WalletStoreError::Corrupt(
            "reserved bytes are not zero".into(),
        ));
    }
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let kdf = KdfParams {
        m_kib: u32_at(20),
        t: u32_at(24),
        p: u32_at(28),
    };
    let salt: [u8; SALT_LEN] = bytes[32..48].try_into().unwrap();
    let nonce: [u8; NONCE_LEN] = bytes[48..72].try_into().unwrap();
    let ct_len = u32_at(72);
    let framed = ENC_HEADER_LEN as u64 + ct_len as u64 + INTEGRITY_LEN as u64;
    if (ct_len as usize) < MIN_CT_LEN || framed != bytes.len() as u64 {
        return Err(WalletStoreError::Corrupt(
            "ciphertext length does not match the file".into(),
        ));
    }
    if !kdf.within_caps() {
        return Err(params_out_of_range());
    }
    Ok(FileState::Encrypted(EncryptedHeader {
        network,
        chain_id,
        kdf,
        salt,
        nonce,
        ct_len,
    }))
}

/// The header of an encrypted file for `network` and `chain_id`; a plaintext
/// file is refused, never read as plaintext.
fn encrypted_header(
    bytes: &[u8],
    network: AddressNetwork,
    chain_id: u32,
) -> Result<EncryptedHeader, WalletStoreError> {
    match classify_for(bytes, Some((network, chain_id)))? {
        FileState::Encrypted(header) => Ok(header),
        FileState::Plaintext => Err(WalletStoreError::NotEncrypted),
    }
}

/// Seal `payload` for `network` and `chain_id` under `cipher`: the encrypted
/// header with a fresh nonce, the ciphertext (payload ‖ tag) with that header as
/// associated data, then the BLAKE3 trailer.
pub(crate) fn seal(
    network: AddressNetwork,
    chain_id: u32,
    cipher: &WalletCipher,
    payload: &[u8],
) -> Result<Vec<u8>, WalletStoreError> {
    let mut buf = Zeroizing::new(Vec::with_capacity(payload.len() + TAG_LEN));
    buf.extend_from_slice(payload);
    seal_in_place(network, chain_id, cipher, buf)
}

/// [`seal`], encrypting `payload` in its own wiping buffer: the only plaintext
/// copy is one this module owns, and it is wiped however this returns — even if
/// encryption failed before transforming it.
fn seal_in_place(
    network: AddressNetwork,
    chain_id: u32,
    cipher: &WalletCipher,
    mut payload: Zeroizing<Vec<u8>>,
) -> Result<Vec<u8>, WalletStoreError> {
    let ct_len = payload.len() + TAG_LEN;
    let total = ENC_HEADER_LEN as u64 + ct_len as u64 + INTEGRITY_LEN as u64;
    if total > MAX_WALLET_FILE_BYTES {
        return Err(WalletStoreError::TooLarge {
            got: total,
            max: MAX_WALLET_FILE_BYTES,
        });
    }
    let mut nonce = [0u8; NONCE_LEN];
    fill_random(&mut nonce)?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&STORE_MAGIC);
    out.extend_from_slice(&STORE_VERSION.to_le_bytes());
    out.push(network.to_byte());
    out.push(FLAG_ENCRYPTED);
    out.extend_from_slice(&[0u8, 0u8]); // reserved
    out.extend_from_slice(&chain_id.to_le_bytes());
    out.push(SUITE_ARGON2ID_XCHACHA20POLY1305);
    out.extend_from_slice(&[0u8; 3]); // suite reserved
    out.extend_from_slice(&cipher.kdf.m_kib.to_le_bytes());
    out.extend_from_slice(&cipher.kdf.t.to_le_bytes());
    out.extend_from_slice(&cipher.kdf.p.to_le_bytes());
    out.extend_from_slice(&cipher.salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&(ct_len as u32).to_le_bytes());
    debug_assert_eq!(out.len(), ENC_HEADER_LEN);
    // In place: `payload` becomes ciphertext ‖ tag.
    cipher
        .aead()?
        .encrypt_in_place(&XNonce::from(nonce), &out, &mut *payload)
        .map_err(|_| WalletStoreError::Corrupt("encryption failed".into()))?;
    if payload.len() != ct_len {
        return Err(WalletStoreError::Corrupt("encryption failed".into()));
    }
    out.extend_from_slice(&payload);
    let digest = integrity(&out);
    out.extend_from_slice(&digest);
    Ok(out)
}

/// Authenticate and decrypt an encrypted file whose header has been checked,
/// then parse its payload. Nothing in the payload is looked at before the tag
/// verifies; the plaintext is wiped when this returns, however it returns.
fn open_sealed(
    bytes: &[u8],
    header: &EncryptedHeader,
    cipher: &WalletCipher,
) -> Result<WalletDocument, WalletStoreError> {
    let aad = &bytes[..ENC_HEADER_LEN];
    let ciphertext = &bytes[ENC_HEADER_LEN..ENC_HEADER_LEN + header.ct_len as usize];
    // Decrypted in place in a wiping buffer this module owns. The tag is
    // verified before anything is decrypted; on failure the buffer still holds
    // ciphertext.
    let mut plaintext = Zeroizing::new(Vec::with_capacity(ciphertext.len()));
    plaintext.extend_from_slice(ciphertext);
    cipher
        .aead()?
        .decrypt_in_place(&XNonce::from(header.nonce), aad, &mut *plaintext)
        .map_err(|_| WalletStoreError::BadPassword)?;
    let (birth_height, keyring) =
        parse_payload(&plaintext, 0, plaintext.len()).map_err(|e| match e {
            // Positions inside a decrypted payload mean nothing to an operator;
            // an authenticated payload that does not parse is corrupt.
            WalletStoreError::Truncated { .. } => {
                WalletStoreError::Corrupt("authenticated payload is truncated".into())
            }
            other => other,
        })?;
    Ok(WalletDocument {
        network: header.network,
        chain_id: header.chain_id,
        birth_height,
        keyring,
    })
}

// ---------------------------------------------------------------------------
// Persistence
// ---------------------------------------------------------------------------

/// Write `doc` to the file `lock` guards, atomically (temp + fsync + rename +
/// directory fsync), with its permissions restricted where the platform
/// supports it.
///
/// TAKES THE LOCK, NOT A PATH. CYCLE 21, PRIORITY 6. This took a bare `&Path`
/// and consulted no lock, so the rule "a wallet file is written only by a
/// caller holding its lock" was a convention every caller had to keep rather
/// than something the signature required. Passing the lock makes the
/// capability and the destination ONE VALUE: there is no second path to
/// disagree with it, and no path comparison -- which, as `WalletLock`'s own
/// documentation records, could not have been written correctly anyway.
pub fn save(lock: &WalletLock, doc: &WalletDocument) -> Result<(), WalletStoreError> {
    // Wiped on every path, including an early error return.
    let bytes = Zeroizing::new(doc.encode());
    write_atomic(lock.wallet_path(), &bytes)
}

/// Write `doc` to the file `lock` guards in the encrypted form under `cipher`
/// (fresh nonce), by the same atomic, private-from-creation write as
/// [`save`]. The temporary file holds ciphertext only.
pub fn save_encrypted(
    lock: &WalletLock,
    doc: &WalletDocument,
    cipher: &WalletCipher,
) -> Result<(), WalletStoreError> {
    let bytes = doc.encode_encrypted(cipher)?;
    write_atomic(lock.wallet_path(), &bytes)
}

/// TEST-ONLY: the path-taking write the public writers used to be.
///
/// ============ WHY THIS EXISTS. CYCLE 21, PRIORITY 6. ============
///
/// [`save`] and [`save_encrypted`] now take a [`WalletLock`], which is the
/// narrowing: a wallet file cannot be written without first acquiring the lock
/// that guards it, and the lock names the file, so there is no second path to
/// disagree with it.
///
/// Test FIXTURES still need to PLANT a wallet file at a chosen path -- that is
/// what a fixture is -- and routing each of those through an acquired lock
/// would change what several of them measure: `concurrent writers of one
/// wallet file` would then be racing the lock rather than the write, which is
/// a different test. So the old shape is kept HERE, under `#[cfg(test)]`,
/// where it cannot be a bypass in anything shipped.
///
/// WALLET-SAVE-AT-TEST-ONLY is this seam's needle, and `sd623` MEASURES its
/// absence from every shipped binary rather than trusting the attribute.
#[cfg(test)]
pub(crate) fn save_at(path: &Path, doc: &WalletDocument) -> Result<(), WalletStoreError> {
    let bytes = Zeroizing::new(doc.encode());
    write_atomic(path, &bytes).map_err(tag_as_test_only)
}

/// Put the needle in a STRING the compiler keeps, not a comment it discards.
///
/// `sd623` searches a binary's bytes, so a `// WALLET-SAVE-AT-TEST-ONLY`
/// comment would make its own control fail -- the needle would be absent from
/// the test binary as well, and a search that finds nothing anywhere
/// establishes nothing about anything. `INJECTED-COMMIT-FAULT` is carried the
/// same way, inside a formatted error, for the same reason.
#[cfg(test)]
fn tag_as_test_only(e: WalletStoreError) -> WalletStoreError {
    match e {
        WalletStoreError::Io(m) => WalletStoreError::Io(format!("WALLET-SAVE-AT-TEST-ONLY: {m}")),
        other => other,
    }
}

/// [`save_at`] for the encrypted form. TEST-ONLY; see [`save_at`].
#[cfg(test)]
pub(crate) fn save_encrypted_at(
    path: &Path,
    doc: &WalletDocument,
    cipher: &WalletCipher,
) -> Result<(), WalletStoreError> {
    let bytes = doc.encode_encrypted(cipher)?;
    write_atomic(path, &bytes).map_err(tag_as_test_only)
}

/// The atomic write both forms share: temp file created private and exclusive
/// (H-6), written, `fsync`ed, renamed over `path`, directory `fsync`ed, mode
/// re-applied.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), WalletStoreError> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
    }
    // A stale temp is unlinked (the name, never a symlink's target); the new
    // one is exclusive and 0600 from creation.
    //
    // WHAT BECOMES OF A TEMP WHOSE RENAME FAILS IS PLATFORM-DEPENDENT, and this
    // comment used to claim otherwise -- it said the temp "stays, private, until
    // the next save unlinks it", which cost real time to disbelieve when three
    // Linux tests failed looking for it. `commit_keeping_handle` sweeps the
    // staged temporary on its error paths, deliberately: a temporary that
    // outlives the operation that made it can hold PLAINTEXT KEY MATERIAL
    // (cycle 16). Where the failure lands before that sweep, the temp remains,
    // owner-only. Either way the invariant holds -- no invalid wallet is
    // published, nothing readable is exposed, existing data is untouched, and
    // the caller is told the save failed -- and that invariant, not the temp's
    // existence, is what the h6 and m13 tests assert.
    // THE PERMISSIONS ARE ESTABLISHED ON THE TEMP, BEFORE THE RENAME, WHICH IS
    // THE ONLY PLACE A REFUSAL COSTS NOTHING (Codex finding B5, corrected
    // 2026-12-02).
    //
    // What was here: stage, commit, then reopen the committed wallet, narrow
    // its DACL, and `eprintln!("warning: ...")` on either failure, returning
    // `Ok(())` regardless. By then the bytes were in place, so the check's
    // result changed nothing any caller or operator could act on — a
    // verification that cannot fail is not a verification.
    //
    // The file that becomes the wallet is the temp: `rename` moves the object,
    // and the object keeps its own access-control list. So checking the temp
    // checks exactly the bytes and exactly the permissions that are about to
    // become the wallet, and a failure here abandons a private temp and leaves
    // the existing wallet untouched. That is what "fail closed" has to mean
    // for a file whose previous version is the participant's only copy.
    // AND IT CANNOT OUTLIVE THIS PROCESS. Every wallet this crate saves comes
    // through here, so this is where the property belongs rather than at the
    // individual callers. See `fs_atomic::stage_volatile`.
    let staged = crate::fs_atomic::stage_volatile(path, bytes).map_err(io)?;
    if let Err(e) = confirm_private(staged.file_handle()) {
        staged.abandon();
        return Err(e);
    }
    // THE INSTALLED OBJECT IS THE STAGED OBJECT, AND THE HANDLE PROVES IT
    // (Codex Cycle 12: "its final pathname lookup does not prove the installed
    // wallet is that same object"). `commit_keeping_handle` renames the staged
    // file by its handle into a directory handle and gives the handle back, so
    // what follows is about the file that IS the wallet -- not about whatever
    // the wallet's path resolves to a moment later.
    //
    // What used to be here: `commit()`, then `open_for_permission_change(path)`
    // -- a fresh lookup by name, whose result was then narrowed and confirmed.
    // Two lookups and one object, with no way to establish they agreed; the
    // comment above it even said so, calling the second check "about what the
    // wallet's own path now resolves to" as though that were the stronger
    // claim. It is the weaker one.
    let installed = staged.commit_keeping_handle().map_err(io)?;
    let _ = crate::fs_atomic::sync_parent(path);
    // THE HANDLE MUST BE ABLE TO DO THE JOB. On Windows narrowing a DACL needs
    // `WRITE_DAC`: with a read-only handle `SetSecurityInfo` returns
    // ERROR_ACCESS_DENIED, and with the result discarded (`let _ =`, as it was
    // until 2026-12-01) that refusal would have been invisible. On Unix
    // `fchmod` needs no particular access mode, which is why this went
    // unnoticed. The staging handle now carries `WRITE_DAC` for exactly this.
    //
    // The failure is still not fatal: the file was created by
    // `fs_atomic::create_private`, which already gave it an owner-only DACL
    // and verified it, so this is the second of two and a belt. It is reported
    // rather than dropped. A failure here is an error and NOT a warning, and
    // it says plainly that the bytes are in place -- because they are, and a
    // caller told "the save failed" would retry or restore, which is worse
    // than knowing the truth.
    if let Err(e) = restrict_permissions(&installed) {
        return Err(WalletStoreError::WrittenButNotConfirmedPrivate {
            path: path.display().to_string(),
            reason: format!("its permissions could not be narrowed or confirmed: {e}"),
        });
    }
    // AND READ BACK FROM THE DESCRIPTOR AFTERWARDS. Narrowing a DACL and
    // confirming one are different operations: `set_owner_only` reports
    // whether the call succeeded, `require_owner_only` reports what the object
    // now says. Cycle 10's lesson was that a readback must check the fact it
    // claims to check; this is the readback.
    if let Err(e) = confirm_private(&installed) {
        return Err(WalletStoreError::WrittenButNotConfirmedPrivate {
            path: path.display().to_string(),
            reason: format!("it is in place and did not read back as private to you: {e}"),
        });
    }
    Ok(())
}

/// Fail unless `f` is readable only by this account.
///
/// On Windows this is the full check `win_private::require_owner_only` makes —
/// owner, a present and PROTECTED DACL, no inherited entry, no other trustee,
/// no unclassifiable entry. On Unix it is the mode bits.
#[cfg(windows)]
fn confirm_private(f: &File) -> Result<(), WalletStoreError> {
    let user = crate::win_private::current_user().map_err(io)?;
    crate::win_private::require_owner_only(f, &user)
        .map_err(|reason| WalletStoreError::NotPrivate { reason })
}

#[cfg(unix)]
fn confirm_private(f: &File) -> Result<(), WalletStoreError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = f.metadata().map_err(io)?.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(WalletStoreError::NotPrivate {
            reason: format!(
                "it is mode {mode:o}, which grants group or other access; a wallet is 0600"
            ),
        });
    }
    Ok(())
}

/// Neither Unix nor Windows: no mechanism, and nothing is claimed. Consistent
/// with `restrict_permissions` for the same platforms.
#[cfg(not(any(unix, windows)))]
fn confirm_private(_f: &File) -> Result<(), WalletStoreError> {
    Ok(())
}

// `open_for_permission_change` WAS HERE AND IS GONE. It opened the installed
// wallet by path with READ_CONTROL | WRITE_DAC so its permissions could be
// narrowed after the rename. Nothing calls it now: the staging handle carries
// `WRITE_DAC` and survives the handle-bound rename, so the narrowing and the
// readback both happen on the object itself. Deleted rather than left behind,
// because a spare way to get a writable handle on the wallet by name is the
// thing this cycle set out to remove.
/// Classify the wallet file at `path` from its public framing, without any
/// secret or key derivation: `None` when there is no file. The size cap is
/// checked from metadata before the file is read.
pub fn classify_file(path: &Path) -> Result<Option<FileState>, WalletStoreError> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    if meta.len() > MAX_WALLET_FILE_BYTES {
        return Err(WalletStoreError::TooLarge {
            got: meta.len(),
            max: MAX_WALLET_FILE_BYTES,
        });
    }
    let mut bytes = std::fs::read(path).map_err(io)?;
    let state = classify(&bytes);
    bytes.zeroize();
    state.map(Some)
}

/// The bytes of the wallet file at `path`, read once into wiping memory, for
/// an operation that must work from one snapshot (migration). `path` must be a
/// regular file — a symlink or anything else is refused — within the size cap.
pub fn read_regular(path: &Path) -> Result<Zeroizing<Vec<u8>>, WalletStoreError> {
    match crate::fs_atomic::existing(path).map_err(io)? {
        crate::fs_atomic::Existing::File { .. } => {}
        crate::fs_atomic::Existing::Missing => {
            return Err(WalletStoreError::Io(format!(
                "{} does not exist",
                path.display()
            )));
        }
        crate::fs_atomic::Existing::Other => {
            return Err(WalletStoreError::Io(format!(
                "{} is not a regular file (a symlink or special file is refused)",
                path.display()
            )));
        }
    }
    let meta = std::fs::symlink_metadata(path).map_err(io)?;
    if meta.len() > MAX_WALLET_FILE_BYTES {
        return Err(WalletStoreError::TooLarge {
            got: meta.len(),
            max: MAX_WALLET_FILE_BYTES,
        });
    }
    Ok(Zeroizing::new(std::fs::read(path).map_err(io)?))
}

/// Read a wallet file, verifying magic, version, and integrity. The file buffer
/// is zeroized after parsing so secret bytes do not linger in a heap allocation.
pub fn load(path: &Path) -> Result<WalletDocument, WalletStoreError> {
    let meta = std::fs::metadata(path).map_err(io)?;
    if meta.len() > MAX_WALLET_FILE_BYTES {
        return Err(WalletStoreError::TooLarge {
            got: meta.len(),
            max: MAX_WALLET_FILE_BYTES,
        });
    }
    let mut bytes = std::fs::read(path).map_err(io)?;
    let out = WalletDocument::decode(&bytes);
    bytes.zeroize();
    out
}

/// Read an encrypted wallet file for `network` and `chain_id` and open it with
/// `passphrase`, returning the document and the cipher it was opened with. The
/// size cap is checked from metadata before the file is read; a plaintext file
/// is refused ([`WalletStoreError::NotEncrypted`]), never read as plaintext.
pub fn load_encrypted_for(
    path: &Path,
    network: AddressNetwork,
    chain_id: u32,
    passphrase: &Passphrase,
) -> Result<(WalletDocument, WalletCipher), WalletStoreError> {
    let meta = std::fs::metadata(path).map_err(io)?;
    if meta.len() > MAX_WALLET_FILE_BYTES {
        return Err(WalletStoreError::TooLarge {
            got: meta.len(),
            max: MAX_WALLET_FILE_BYTES,
        });
    }
    let bytes = std::fs::read(path).map_err(io)?;
    WalletDocument::decode_encrypted(&bytes, network, chain_id, passphrase)
}

/// Read a wallet file and require it to match `network` and `chain_id`.
pub fn load_for(
    path: &Path,
    network: AddressNetwork,
    chain_id: u32,
) -> Result<WalletDocument, WalletStoreError> {
    let doc = load(path)?;
    if doc.network != network {
        return Err(WalletStoreError::WrongNetwork {
            expected: network,
            got: doc.network,
        });
    }
    if doc.chain_id != chain_id {
        return Err(WalletStoreError::WrongChainId {
            expected: chain_id,
            got: doc.chain_id,
        });
    }
    Ok(doc)
}

/// Create the file a secret will be written to (H-6). On Unix it is created
/// exclusively (`O_CREAT|O_EXCL`), so an object already at `path` — a file
/// someone else created after the stale one was removed, or a symlink — is
/// refused rather than truncated or followed, and with mode `0600`, so it is
/// private from the instant it exists: nothing depends on a later `chmod`.
/// Production writes go through [`crate::fs_atomic`]; this is its H-6 probe.
#[cfg(test)]
fn create_secret_file(path: &Path) -> Result<File, WalletStoreError> {
    crate::fs_atomic::create_private(path).map_err(io)
}

#[cfg(unix)]
fn restrict_permissions(f: &File) -> Result<(), WalletStoreError> {
    use std::os::unix::fs::PermissionsExt;
    let mut p = f.metadata().map_err(io)?.permissions();
    p.set_mode(0o600);
    f.set_permissions(p).map_err(io)
}

/// Windows: replace the file's access-control list with one naming only this
/// user, block inheritance, and verify it took.
///
/// CORRECTED 2026-12-01 (cycle 10). This was `Ok(())`, with the comment
/// "Windows has no mode bits; the file inherits the user profile ACL.
/// Documented as a limitation rather than silently claimed to be restricted."
/// The documenting was honest and the limitation was real: a wallet file that
/// already existed kept whatever its directory granted, and this function —
/// called on every save, after the bytes are on disk — was the last place that
/// could have narrowed it.
///
/// It is called on the committed wallet, so an existing participant's wallet
/// is tightened the first time this build saves it, not only a new one.
#[cfg(windows)]
fn restrict_permissions(f: &File) -> Result<(), WalletStoreError> {
    crate::win_private::set_owner_only(f).map_err(io)
}

/// Neither Unix nor Windows: no mechanism, and nothing is claimed.
#[cfg(not(any(unix, windows)))]
fn restrict_permissions(_f: &File) -> Result<(), WalletStoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    include!("econ_wallet_store_tests.rs");
}
