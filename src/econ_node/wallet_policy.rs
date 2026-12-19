//! Wallet storage policy against the wallet file (M-13, OPEN-2).
//!
//! `node.toml` may say how the wallet is stored — `[wallet] encryption =
//! "none"` or `"passphrase"` — or, in a directory created before the policy
//! existed, say nothing. The wallet file says what it actually is. This module
//! decides, from those two facts alone and without any secret, whether the node
//! may go on (docs/wallet/Wallet-Encryption-Design.md §7):
//!
//! | `[wallet] encryption` | no wallet file | plaintext file | encrypted file |
//! |---|---|---|---|
//! | absent | refuse: choose | legacy plaintext on an allowlisted network, with a warning; otherwise refuse | refuse |
//! | `none` | create plaintext (`init` only) | open | refuse |
//! | `passphrase` | create encrypted (`init` only, with a passphrase) | refuse | unlock with a passphrase |
//!
//! Configuration never overrides the file and the file never overrides the
//! configuration; nothing falls back, and nothing is converted.

use std::path::Path;

use super::config::{NodeConfig, WalletEncryption};
use super::profile::NetworkProfile;
use crate::econ_wallet_store::{self as store, FileState};

/// How the node may use its wallet, once the policy and the file agree.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WalletAccess {
    /// `none` and a plaintext file.
    Plaintext,
    /// No `[wallet]` table, an existing plaintext file, on a network that ran
    /// before the policy existed. Opened as it always was, with
    /// [`LEGACY_WALLET_WARNING`] every time.
    LegacyPlaintext,
    /// `none` and no file yet: `init` creates a plaintext wallet.
    CreatePlaintext,
    /// `passphrase` and an encrypted file: opened with an unlock passphrase.
    Encrypted,
    /// `passphrase` and no file yet: `init` creates an encrypted wallet from a
    /// passphrase being set. Never a plaintext one first.
    CreateEncrypted,
}

/// Which passphrase a wallet access needs, if any.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PassphrasePurpose {
    /// Unlock an existing encrypted wallet: 1–1,024 bytes.
    Unlock,
    /// Set the passphrase of a new encrypted wallet: 12–1,024 bytes, entered
    /// twice at a terminal.
    Set,
}

impl WalletAccess {
    /// The passphrase this access needs: `None` for a plaintext wallet.
    pub fn passphrase_purpose(self) -> Option<PassphrasePurpose> {
        match self {
            WalletAccess::Encrypted => Some(PassphrasePurpose::Unlock),
            WalletAccess::CreateEncrypted => Some(PassphrasePurpose::Set),
            WalletAccess::Plaintext
            | WalletAccess::LegacyPlaintext
            | WalletAccess::CreatePlaintext => None,
        }
    }
}

/// Printed every time a legacy plaintext wallet is opened.
pub const LEGACY_WALLET_WARNING: &str = "this wallet is plaintext, and node.toml has no \
explicit wallet encryption policy ([wallet] encryption). It is opened as before, \
for compatibility with directories created before the policy existed; neither \
node.toml nor the wallet is changed. Choose `none` or `passphrase` explicitly \
before mainnet.";

/// What the wallet file is, judged without a secret.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WalletFile {
    /// No wallet file.
    Missing,
    /// The v1 plaintext form.
    Plaintext,
    /// The encrypted form.
    Encrypted,
}

/// Why the wallet policy and the wallet file do not let the node go on. Every
/// message names what to do; none carries a secret.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WalletPolicyError {
    /// A new data directory without an explicit choice.
    ChoiceRequired,
    /// The wallet is (or is to be) encrypted and no passphrase was supplied.
    CredentialRequired,
    /// A passphrase was supplied for a wallet that is not encrypted.
    CredentialNotNeeded,
    /// The passphrase did not open the wallet: wrong, or the file was modified.
    WrongPassphrase,
    /// A passphrase outside the accepted length, in bytes.
    PassphraseLength {
        /// The shortest accepted.
        min: usize,
        /// The longest accepted.
        max: usize,
    },
    /// The policy and the file disagree.
    Mismatch {
        /// What `node.toml` says.
        config: WalletEncryption,
        /// What the file is.
        file: WalletFile,
    },
    /// An encrypted wallet, and no `[wallet]` table.
    EncryptedWithoutPolicy,
    /// A plaintext wallet with no `[wallet]` table, on a network that is not
    /// `--wallet-encryption none` was asked for on a network that does not
    /// allow a plaintext wallet to be created (CYCLE-8 A-3). Nothing is
    /// written: the refusal happens before the directory is initialised.
    PlaintextInitNotAllowed {
        /// The network that refused.
        network: &'static str,
    },
    /// allowed the legacy exception.
    LegacyNotAllowed {
        /// The network.
        network: &'static str,
    },
    /// No wallet file in a directory that has been initialised; only `init`
    /// creates one.
    WalletMissing,
    /// The data directory has not been initialised.
    NotInitialized {
        /// The directory, as given.
        dir: String,
    },
    /// `init --wallet-encryption` on a directory that already has a
    /// configuration with another policy, or with none.
    InitDoesNotChangePolicy {
        /// What was asked for.
        asked: WalletEncryption,
        /// What `node.toml` says.
        config: Option<WalletEncryption>,
    },
    /// The wallet file could not be classified.
    Unreadable(String),
}

/// The `init` syntax every refusal points to.
pub const INIT_SYNTAX: &str = "veltris-node init --dir <DIR> --wallet-encryption none|passphrase";

impl core::fmt::Display for WalletPolicyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            WalletPolicyError::ChoiceRequired => write!(
                f,
                "a new data directory needs an explicit wallet encryption choice: \
                 `--wallet-encryption none` (a plaintext wallet) or \
                 `--wallet-encryption passphrase` (an encrypted wallet). There is no \
                 default. Run `{INIT_SYNTAX}`."
            ),
            // PER-PLATFORM (cycle 16), for the reason given on
            // `CredentialError::Required`: `--passphrase-fd` is refused on
            // Windows, so naming it first there sends an operator to the one
            // route that cannot work.
            #[cfg(windows)]
            WalletPolicyError::CredentialRequired => write!(
                f,
                "the wallet encryption policy is `passphrase` and no passphrase was \
                 supplied. Put it in a file named `veltris-wallet-passphrase` inside \
                 the directory named by CREDENTIALS_DIRECTORY, or run the command at \
                 a terminal. `--passphrase-fd` is not available on Windows. Nothing \
                 was created or opened, and no plaintext wallet was made in its place."
            ),
            #[cfg(not(windows))]
            WalletPolicyError::CredentialRequired => write!(
                f,
                "the wallet encryption policy is `passphrase` and no passphrase was \
                 supplied. Give one with `--passphrase-fd <N>`, as the systemd \
                 credential `veltris-wallet-passphrase`, or at a terminal. Nothing \
                 was created or opened, and no plaintext wallet was made in its place."
            ),
            WalletPolicyError::CredentialNotNeeded => write!(
                f,
                "a wallet passphrase was supplied, but this wallet is not encrypted \
                 (wallet encryption `none`). Nothing was opened; supply no passphrase \
                 for it."
            ),
            WalletPolicyError::WrongPassphrase => write!(
                f,
                "the passphrase did not open the wallet: it is the wrong passphrase, \
                 or the wallet file was modified. The two cannot be told apart. \
                 Nothing was changed."
            ),
            WalletPolicyError::PassphraseLength { min, max } => write!(
                f,
                "the passphrase must be {min} to {max} bytes. Nothing was created or \
                 opened."
            ),
            WalletPolicyError::Mismatch { config, file } => write!(
                f,
                "node.toml says the wallet encryption is `{}`, but the wallet file is \
                 {}. Neither is changed to match the other; correct whichever one is \
                 wrong.",
                config.as_str(),
                match file {
                    WalletFile::Missing => "missing",
                    WalletFile::Plaintext => "plaintext",
                    WalletFile::Encrypted => "encrypted",
                }
            ),
            WalletPolicyError::EncryptedWithoutPolicy => write!(
                f,
                "the wallet file is encrypted, but node.toml has no [wallet] encryption \
                 setting. Add `[wallet]` with `encryption = \"passphrase\"` to node.toml; \
                 an encrypted wallet is never opened without one."
            ),
            WalletPolicyError::PlaintextInitNotAllowed { network } => write!(
                f,
                "network `{network}` does not allow a plaintext wallet to be created. \
                 Use `--wallet-encryption passphrase`, which asks for a passphrase and \
                 encrypts the wallet with it. Nothing was created."
            ),
            WalletPolicyError::LegacyNotAllowed { network } => write!(
                f,
                "node.toml has no [wallet] encryption setting, and on {network} a wallet \
                 is never opened without one. Add `[wallet]` with `encryption = \"none\"` \
                 or `\"passphrase\"` to node.toml."
            ),
            WalletPolicyError::WalletMissing => write!(
                f,
                "this data directory has a node.toml but no wallet file. Only `init` \
                 creates a wallet: run `{INIT_SYNTAX}` for this directory."
            ),
            WalletPolicyError::NotInitialized { dir } => write!(
                f,
                "{dir} has not been initialised; nothing was created. Run \
                 `veltris-node init --dir {dir} --wallet-encryption none|passphrase` first."
            ),
            WalletPolicyError::InitDoesNotChangePolicy { asked, config } => match config {
                Some(c) => write!(
                    f,
                    "this directory is already initialised with wallet encryption `{}`, \
                     not `{}`; `init` does not change an existing directory.",
                    c.as_str(),
                    asked.as_str()
                ),
                None => write!(
                    f,
                    "this directory was initialised before the wallet encryption policy \
                     existed and node.toml has no [wallet] setting; `init` does not add \
                     one. Run `init` without --wallet-encryption to use it as it is, or \
                     add `[wallet]` to node.toml deliberately."
                ),
            },
            WalletPolicyError::Unreadable(detail) => write!(
                f,
                "the wallet file could not be read to check its form ({detail}). \
                 Restore wallet.vwlt from a backup if it is damaged."
            ),
        }
    }
}

impl std::error::Error for WalletPolicyError {}

/// What the wallet file at `path` is, from its public framing alone: no
/// passphrase and no key derivation.
pub fn wallet_file(path: &Path) -> Result<WalletFile, WalletPolicyError> {
    match store::classify_file(path) {
        Ok(None) => Ok(WalletFile::Missing),
        Ok(Some(FileState::Plaintext)) => Ok(WalletFile::Plaintext),
        Ok(Some(FileState::Encrypted(_))) => Ok(WalletFile::Encrypted),
        Err(e) => Err(WalletPolicyError::Unreadable(format!("{e:?}"))),
    }
}

/// Decide from the policy, the network and the file. `may_create` is `true`
/// only for `init`.
pub fn decide(
    policy: Option<WalletEncryption>,
    profile: &NetworkProfile,
    file: WalletFile,
    may_create: bool,
) -> Result<WalletAccess, WalletPolicyError> {
    use WalletEncryption as E;
    use WalletFile as F;
    match (policy, file) {
        // CYCLE-8 A-3: creating a plaintext wallet is a per-network
        // decision, not a universal one. Refused where the profile says so,
        // BEFORE anything is written.
        (Some(E::None), F::Missing) if may_create && profile.plaintext_wallet_init => {
            Ok(WalletAccess::CreatePlaintext)
        }
        (Some(E::None), F::Missing) if may_create => {
            Err(WalletPolicyError::PlaintextInitNotAllowed {
                network: profile.id,
            })
        }
        (Some(E::None), F::Missing) => Err(WalletPolicyError::WalletMissing),
        (Some(E::None), F::Plaintext) => Ok(WalletAccess::Plaintext),
        (Some(E::Passphrase), F::Missing) if may_create => Ok(WalletAccess::CreateEncrypted),
        (Some(E::Passphrase), F::Missing) => Err(WalletPolicyError::WalletMissing),
        (Some(E::Passphrase), F::Encrypted) => Ok(WalletAccess::Encrypted),
        (Some(config), file) => Err(WalletPolicyError::Mismatch { config, file }),
        (None, F::Missing) => Err(WalletPolicyError::ChoiceRequired),
        (None, F::Plaintext) if profile.legacy_plaintext_wallet => {
            Ok(WalletAccess::LegacyPlaintext)
        }
        (None, F::Plaintext) => Err(WalletPolicyError::LegacyNotAllowed {
            network: profile.id,
        }),
        (None, F::Encrypted) => Err(WalletPolicyError::EncryptedWithoutPolicy),
    }
}

/// [`decide`] for a configuration and its own wallet file.
pub fn check(
    config: &NodeConfig,
    profile: &NetworkProfile,
    may_create: bool,
) -> Result<WalletAccess, WalletPolicyError> {
    let file = wallet_file(&config.wallet_path())?;
    decide(config.wallet_encryption(), profile, file, may_create)
}

// ==========================================================================
// CYCLE-8 A-3: creating a plaintext wallet is a per-network decision
// ==========================================================================
//
// MEASURED FIRST, then fixed. `init --wallet-encryption none` succeeded on the
// public testnet with no console and no credential, and on mainnet it was
// refused only because the genesis is unset -- so publishing the genesis would
// have opened a path to a PLAINTEXT MAINNET WALLET. These tests pin the gate
// to the profiles rather than to a list written here, so a network added later
// gets whatever its own profile says and no test has to be remembered.
#[cfg(test)]
mod cycle8_plaintext_init {
    use super::*;
    use crate::econ_node::{mainnet, public_testnet, testnet};

    #[test]
    fn a3_mainnet_refuses_to_create_a_plaintext_wallet() {
        let p = mainnet::profile();
        assert!(
            !p.plaintext_wallet_init,
            "the mainnet profile must not allow plaintext wallet creation"
        );
        let r = decide(Some(WalletEncryption::None), &p, WalletFile::Missing, true);
        match r {
            Err(WalletPolicyError::PlaintextInitNotAllowed { network }) => {
                assert_eq!(network, mainnet::NETWORK_ID);
            }
            other => panic!("mainnet allowed a plaintext wallet to be created: {other:?}"),
        }
    }

    /// The refusal must name the usable alternative. A refusal that only says
    /// no sends a participant looking for a way around it.
    #[test]
    fn a3_the_refusal_names_the_encrypted_alternative_and_promises_nothing_written() {
        let text = format!(
            "{}",
            WalletPolicyError::PlaintextInitNotAllowed {
                network: mainnet::NETWORK_ID,
            }
        );
        assert!(text.contains(mainnet::NETWORK_ID), "{text}");
        assert!(text.contains("--wallet-encryption passphrase"), "{text}");
        assert!(text.contains("Nothing was created"), "{text}");
    }

    /// Mainnet still creates an ENCRYPTED wallet. A gate that refused both
    /// would have made mainnet uninitialisable, which is not the fix.
    #[test]
    fn a3_mainnet_still_creates_an_encrypted_wallet() {
        assert!(matches!(
            decide(
                Some(WalletEncryption::Passphrase),
                &mainnet::profile(),
                WalletFile::Missing,
                true
            ),
            Ok(WalletAccess::CreateEncrypted)
        ));
    }

    /// NOTHING that can run today changes. The public testnet has live
    /// participants and ends 2026-12-24; taking a documented command away from
    /// them mid-run would be the wrong kind of fix.
    #[test]
    fn a3_the_two_testnets_are_unchanged() {
        for p in [public_testnet::profile(), testnet::profile()] {
            assert!(
                p.plaintext_wallet_init,
                "{} must keep creating plaintext wallets",
                p.id
            );
            assert!(matches!(
                decide(Some(WalletEncryption::None), &p, WalletFile::Missing, true),
                Ok(WalletAccess::CreatePlaintext)
            ));
        }
    }

    /// The gate is on CREATION only. An existing plaintext wallet still opens,
    /// on every network, including mainnet: refusing to open one would lock a
    /// participant out of their own coins to make a point about hygiene.
    #[test]
    fn a3_an_existing_plaintext_wallet_still_opens_everywhere() {
        for p in [
            mainnet::profile(),
            public_testnet::profile(),
            testnet::profile(),
        ] {
            assert!(
                matches!(
                    decide(
                        Some(WalletEncryption::None),
                        &p,
                        WalletFile::Plaintext,
                        false
                    ),
                    Ok(WalletAccess::Plaintext)
                ),
                "{} refused to open an existing plaintext wallet",
                p.id
            );
        }
    }

    /// `may_create` false must not be turned into a creation by the new arm.
    #[test]
    fn a3_without_may_create_the_answer_is_still_wallet_missing() {
        for p in [mainnet::profile(), testnet::profile()] {
            assert!(matches!(
                decide(Some(WalletEncryption::None), &p, WalletFile::Missing, false),
                Err(WalletPolicyError::WalletMissing)
            ));
        }
    }

    /// The two flags are independent questions and are NOT kept in step.
    ///
    /// MY OWN COMMENT IN `profile.rs` FIRST SAID THEY WERE, AND THIS TEST
    /// CAUGHT IT on its first run. They agree on mainnet (both false) and on
    /// the private testnet (both true), and they DISAGREE on the public
    /// testnet, where the legacy exception is off and explicit creation
    /// stays on. That is deliberate, and it is measured: `init
    /// --wallet-encryption none --network veltris-public-testnet-1`
    /// succeeds today with no console and no credential, that network has
    /// live participants, and it ends 2026-12-24. Refusing a documented
    /// command mid-run would be the wrong kind of fix.
    ///
    /// So each network's pair is pinned on its own, with its reason, rather
    /// than tied to the other flag by a rule that is not true.
    #[test]
    fn a3_each_network_pins_its_own_two_wallet_flags() {
        // (network, legacy_plaintext_wallet, plaintext_wallet_init)
        let expected: &[(&str, bool, bool)] = &[
            (mainnet::NETWORK_ID, false, false),
            (public_testnet::NETWORK_ID, false, true),
            (testnet::NETWORK_ID, true, true),
        ];
        let all = NetworkProfile::all();
        assert_eq!(
            all.len(),
            expected.len(),
            "a network was added or removed; decide its two wallet flags here"
        );
        for p in all {
            let row = expected
                .iter()
                .find(|(id, _, _)| *id == p.id)
                .unwrap_or_else(|| panic!("no decision recorded for network {}", p.id));
            assert_eq!(p.legacy_plaintext_wallet, row.1, "{}: legacy flag", p.id);
            assert_eq!(p.plaintext_wallet_init, row.2, "{}: init flag", p.id);
        }
        // The one that matters for launch, stated on its own so it cannot
        // be lost inside a table: mainnet refuses both.
        let m = mainnet::profile();
        assert!(!m.legacy_plaintext_wallet && !m.plaintext_wallet_init);
    }
}
