//! `veltris-node wallet decrypt`: an encrypted wallet back to plaintext, as
//! the operator has already decided (M-13 reverse migration,
//! docs/wallet/Wallet-Encryption-Design.md §9.3).
//!
//! The opt-out is recorded first, by the operator: decrypt runs only when
//! `node.toml` already says `[wallet] encryption = "none"`, and it never writes
//! `node.toml`. That makes it a single-file operation: the wallet is encrypted
//! (`none` + encrypted, which the node refuses to start from) until the one
//! rename that makes it plaintext (`none` + plaintext, consistent). There is no
//! cross-file window, no journal and no resume state.
//!
//! | policy | wallet file | what this command does |
//! |---|---|---|
//! | `none` | encrypted | decrypt |
//! | `none` | plaintext | nothing: already plaintext |
//! | absent, legacy network | plaintext | nothing: already plaintext |
//! | `passphrase` | encrypted | refuse: set `none` first |
//! | `passphrase` | plaintext | refuse: that is `wallet encrypt`'s to finish |
//! | absent | encrypted | refuse: an explicit `none` is required |
//! | anything else | | refuse |
//!
//! A decrypt holds the wallet lock and works from one snapshot of the
//! encrypted file: one key derivation unlocks it; a byte-for-byte **encrypted**
//! backup is written and verified with the key already derived; the plaintext
//! is staged, read back and compared, renamed into place, and read from disk
//! and compared again. No plaintext backup is made — the wallet itself is the
//! plaintext — and nothing is restored or rewritten automatically.

use std::path::{Path, PathBuf};

use super::config::{NodeConfig, WalletEncryption};
use super::migrate::{effective_uid, ownership, permissive_parent, utc_stamp};
use super::profile::NetworkProfile;
use super::wallet_policy::{self, WalletFile};
use crate::econ_wallet_store::{
    self as store, Passphrase, WalletDocument, WalletLock, WalletStoreError,
};
use crate::fs_atomic::{self, Existing};

/// The exact phrase an operator types at a terminal, in addition to
/// `--write-plaintext`.
pub const ACKNOWLEDGEMENT_PHRASE: &str = "write plaintext wallet";

/// The encrypted backup's name prefix, beside the wallet; a UTC timestamp
/// `yyyymmddThhmmssZ` follows (§9.3, in §9.2's form).
pub const BACKUP_PREFIX: &str = "wallet.vwlt.encrypted-backup-";

/// How the command talks to the operator.
pub trait DecryptIo {
    /// Show `text` to the operator.
    fn notice(&mut self, text: &str);
    /// The typed confirmation where there is a terminal (the flag has
    /// already been checked). An error refuses, with nothing written.
    fn acknowledge(&mut self) -> Result<(), String>;
    /// The encrypted wallet's passphrase (unlock: 1–1,024 bytes).
    fn unlock_passphrase(&mut self) -> Result<Passphrase, String>;
}

/// Options from the command line.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// `--write-plaintext`: required to decrypt, in every mode.
    pub write_plaintext: bool,
}

/// What the command did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// The wallet is now plaintext; `backup` is the encrypted original.
    Decrypted {
        /// The encrypted backup.
        backup: PathBuf,
    },
    /// The wallet was already plaintext: nothing was read or written.
    AlreadyPlaintext,
}

/// Why the command stopped. No variant carries a secret.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DecryptError {
    /// Refused, or failed, with `wallet.vwlt` unchanged.
    /// `backup` names a completed encrypted backup if one was written.
    Unchanged {
        /// Why.
        reason: String,
        /// A completed encrypted backup, if any.
        backup: Option<PathBuf>,
    },
    /// The plaintext wallet was put in place but could not be verified.
    Unverified {
        /// Why.
        reason: String,
        /// The encrypted backup.
        backup: PathBuf,
    },
}

impl core::fmt::Display for DecryptError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DecryptError::Unchanged { reason, backup } => {
                write!(f, "{reason}. wallet.vwlt was not changed.")?;
                if let Some(b) = backup {
                    write!(f, " An encrypted backup was written to {}.", b.display())?;
                }
                Ok(())
            }
            DecryptError::Unverified { reason, backup } => write!(
                f,
                "the reverse migration's final verification FAILED: {reason}. wallet.vwlt \
                 is now plaintext and could not be verified against the encrypted \
                 original. Nothing was restored automatically. Manual recovery is \
                 required: the encrypted original is {} (it opens with the same \
                 passphrase).",
                backup.display()
            ),
        }
    }
}

impl std::error::Error for DecryptError {}

fn refuse(reason: impl Into<String>) -> DecryptError {
    DecryptError::Unchanged {
        reason: reason.into(),
        backup: None,
    }
}

/// What a source state calls for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Plan {
    /// Decrypt (`none` + encrypted).
    Decrypt,
    /// Nothing to do.
    AlreadyPlaintext,
}

/// Decide from the policy, the network and the wallet file alone.
pub fn plan(
    policy: Option<WalletEncryption>,
    profile: &NetworkProfile,
    file: WalletFile,
) -> Result<Plan, String> {
    use WalletEncryption as E;
    use WalletFile as F;
    match (policy, file) {
        (_, F::Missing) => Err("there is no wallet file to decrypt".into()),
        (Some(E::None), F::Encrypted) => Ok(Plan::Decrypt),
        (Some(E::None), F::Plaintext) => Ok(Plan::AlreadyPlaintext),
        (None, F::Plaintext) if profile.legacy_plaintext_wallet => Ok(Plan::AlreadyPlaintext),
        (None, F::Plaintext) => Err(format!(
            "node.toml has no [wallet] encryption setting, and on {} there is no \
             legacy exception",
            profile.id
        )),
        (Some(E::Passphrase), F::Encrypted) => Err(
            "node.toml says `[wallet] encryption = \"passphrase\"`. Decrypting is the \
             operator's decision, recorded first: set `encryption = \"none\"` in \
             node.toml, then run `veltris-node wallet decrypt` (the node will not start \
             in between)"
                .into(),
        ),
        (Some(E::Passphrase), F::Plaintext) => Err(
            "node.toml says `passphrase` and the wallet is plaintext: that is finished \
             by `veltris-node wallet encrypt`, not by decrypt"
                .into(),
        ),
        (None, F::Encrypted) => Err(
            "the wallet is encrypted and node.toml has no [wallet] encryption setting: \
             decrypt needs an explicit `encryption = \"none\"` first"
                .into(),
        ),
    }
}

/// Where a test may make a decrypt fail.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FaultPoint {
    /// After the encrypted backup was created, before it was complete.
    BackupWrite,
    /// The encrypted backup did not verify.
    BackupVerify,
    /// After the plaintext temp was created, before it was complete.
    TempWrite,
    /// The plaintext temp did not read back as the source.
    TempVerify,
    /// After the temp verified, before the rename.
    BeforeRename,
    /// Immediately after the rename.
    AfterRename,
    /// The installed plaintext wallet did not verify.
    FinalCheck,
}

#[cfg(test)]
thread_local! {
    /// Test-only: fail at this point, on this thread.
    pub(crate) static FAULT: std::cell::Cell<Option<FaultPoint>> =
        const { std::cell::Cell::new(None) };
}

fn fault(at: FaultPoint) -> Result<(), String> {
    #[cfg(test)]
    if FAULT.with(|f| f.get()) == Some(at) {
        return Err(format!("injected failure at {at:?}"));
    }
    let _ = at;
    Ok(())
}

/// How the wallet file itself is protected on THIS platform, for the
/// warning below.
///
/// CYCLE-8 A-4. The warning said "Its 0600 permissions are access control,
/// not encryption" on every platform, which was not true of Windows, and the
/// sentence was corrected to describe what Windows actually did: inherit.
///
/// CYCLE-10 PHASE C. Windows no longer inherits. `fs_atomic::create_private`
/// now gives the file an explicit access-control list naming only the user
/// who created it, and verifies it from the handle (`crate::win_private`), so
/// the cycle-8 sentence became false in the opposite direction — it
/// understated the protection, which is the less dangerous error but still an
/// error in a sentence printed immediately before private keys are written in
/// the clear.
///
/// WHAT IT MUST NOT SAY. Not "secure", and not anything that could be read as
/// "this is as good as encryption". An access-control list is defeated by
/// anyone who can take ownership, and it protects nothing once the file is
/// copied somewhere else. Both clauses therefore end the same way.
fn file_protection_clause() -> &'static str {
    #[cfg(unix)]
    {
        "Its 0600 permissions are access control, not encryption."
    }
    #[cfg(windows)]
    {
        "It is created so that only your Windows account may read it, whatever \
         the folder allows, and that is access control, not encryption."
    }
    #[cfg(not(any(unix, windows)))]
    {
        "This platform has no file mode bits: the file carries only the \
         permissions it inherits from its directory, which are access \
         control at best and are not encryption."
    }
}

/// The warning shown before the acknowledgement.
pub fn plaintext_warning(backup: &Path) -> String {
    format!(
        "This writes wallet.vwlt as PLAINTEXT: every private key in it, unencrypted. \
         Anyone who obtains the file may be able to spend the funds it controls. {} \
         Encrypted copies made \
         before now stay encrypted, but snapshots and backups taken from now on may \
         contain the plaintext keys, and Veltris cannot securely erase any copy. The \
         encrypted original is kept, unchanged, as:\n  {}",
        file_protection_clause(),
        backup.display()
    )
}

/// Decrypt the wallet of the initialised data directory `data_dir`, whose
/// `node.toml` must already say `encryption = "none"`; or report that it is
/// already plaintext. `node.toml` is never written.
pub fn decrypt(
    data_dir: &Path,
    opts: &Options,
    io: &mut dyn DecryptIo,
) -> Result<Outcome, DecryptError> {
    // --- the state, without a secret ---
    let config_path = NodeConfig::path_in(data_dir);
    let config_owner = match fs_atomic::existing(&config_path).map_err(|e| refuse(e.to_string()))? {
        Existing::Missing => {
            return Err(refuse(format!(
                "{} has not been initialised (no node.toml)",
                data_dir.display()
            )));
        }
        Existing::Other => return Err(refuse("node.toml is not a regular file")),
        Existing::File { owner, .. } => owner,
    };
    let text = std::fs::read_to_string(&config_path)
        .map_err(|e| refuse(format!("node.toml could not be read: {e}")))?;
    let mut config = NodeConfig::from_toml(&text).map_err(|e| refuse(e.to_string()))?;
    config.data_dir = data_dir.to_path_buf();
    let profile = config.profile().map_err(|e| refuse(e.to_string()))?;
    let wallet_path = config.wallet_path();
    let wallet_owner = match fs_atomic::existing(&wallet_path).map_err(|e| refuse(e.to_string()))? {
        Existing::File { owner, .. } => Some(owner),
        Existing::Missing => None,
        Existing::Other => {
            return Err(refuse(
                "wallet.vwlt is not a regular file (a symlink or special file is refused)",
            ));
        }
    };
    let file = wallet_policy::wallet_file(&wallet_path).map_err(|e| refuse(e.to_string()))?;
    if plan(config.wallet_encryption(), &profile, file).map_err(refuse)? == Plan::AlreadyPlaintext {
        return Ok(Outcome::AlreadyPlaintext);
    }
    let owner = ownership(
        effective_uid(),
        wallet_owner.expect("a classified wallet file exists"),
        config_owner,
    )
    .map_err(refuse)?;
    if !opts.write_plaintext {
        return Err(refuse(
            "decrypting needs --write-plaintext, in every mode: it writes every private \
             key unencrypted",
        ));
    }

    // --- under the wallet lock ---
    let _lock = WalletLock::acquire(&wallet_path).map_err(|e| match e {
        WalletStoreError::LockContention(_) => refuse(
            "the wallet is in use — a node (or another command) holds its lock. Stop \
             the node first",
        ),
        other => refuse(format!("the wallet lock could not be taken: {other:?}")),
    })?;
    if wallet_policy::wallet_file(&wallet_path).map_err(|e| refuse(e.to_string()))? != file {
        return Err(refuse("the wallet file changed while the command started"));
    }
    let (net, chain_id) = (profile.address_network, profile.chain_id);
    // One snapshot: the backup is these bytes, and the document is decrypted
    // from these bytes.
    let source = store::read_regular(&wallet_path).map_err(|e| refuse(format!("{e:?}")))?;

    let backup = wallet_path
        .parent()
        .unwrap_or(Path::new("."))
        .join(format!("{BACKUP_PREFIX}{}", utc_stamp()));
    if !matches!(
        fs_atomic::existing(&backup).map_err(|e| refuse(e.to_string()))?,
        Existing::Missing
    ) {
        return Err(refuse(format!(
            "{} already exists; a backup never replaces anything (the name carries the \
             time to the second: run the command again in a moment)",
            backup.display()
        )));
    }
    // WHERE THE PLAINTEXT IS ABOUT TO GO, BEFORE THE OPERATOR IS ASKED TO
    // ACKNOWLEDGE IT AND BEFORE THE PASSPHRASE IS READ (Codex Cycle 12:
    // "`econ_node/decrypt.rs::decrypt` also installs a plaintext wallet
    // through the shared staging path"). Until 2026-12-02 this command had no
    // destination check of any kind -- only `permissive_parent` on the
    // encrypted backup, as a notice, AFTER the acknowledgement. The one
    // command whose purpose is to write unencrypted keys to disk was the one
    // that never looked at where they were landing.
    //
    // A refusal here leaves the wallet ENCRYPTED, so unlike `wallet encrypt`
    // there is nothing traded away by failing closed. See
    // `migrate::unsafe_plaintext_destination` for why the two commands treat
    // the same directory differently.
    if let Some(reason) = super::migrate::unsafe_plaintext_destination(&wallet_path) {
        return Err(refuse(reason));
    }
    // And the encrypted backup's destination, also before the acknowledgement:
    // an operator about to type the phrase is the one person who can still
    // choose somewhere else. This was reported after the backup had been
    // written.
    if let Some(warning) = permissive_parent(&backup) {
        io.notice(&warning);
    }
    io.notice(&plaintext_warning(&backup));
    io.acknowledge().map_err(refuse)?;

    // --- the one key derivation ---
    let passphrase = io.unlock_passphrase().map_err(refuse)?;
    let unlocked = WalletDocument::decode_encrypted(&source, net, chain_id, &passphrase);
    drop(passphrase);
    let (doc, cipher) = unlocked.map_err(|e| match e {
        WalletStoreError::BadPassword => refuse(
            "the passphrase did not open the wallet (wrong passphrase, or the file was \
             modified)",
        ),
        other => refuse(format!(
            "the encrypted wallet could not be opened: {other:?}"
        )),
    })?;
    if doc.network != net || doc.chain_id != chain_id {
        return Err(refuse("the wallet is for another network or chain"));
    }

    // --- the encrypted backup, verified with the key already derived ---
    write_backup(&backup, &source, owner, |back| {
        let reopened = WalletDocument::decode_encrypted_with(back, net, chain_id, &cipher)
            .map_err(|e| format!("it did not authenticate: {e:?}"))?;
        if reopened != doc {
            return Err("it did not decrypt to the wallet".into());
        }
        Ok(())
    })
    .map_err(refuse)?;
    drop(cipher);
    let unchanged = |reason: String| DecryptError::Unchanged {
        reason,
        backup: Some(backup.clone()),
    };

    // --- the plaintext: staged, read back, compared, then put in place ---
    let plain = zeroize::Zeroizing::new(doc.encode());
    // STAGED SO THAT IT CANNOT OUTLIVE THIS PROCESS (cycle 17, Codex Cycle 16:
    // "a crash can leave a protected temporary containing plaintext"). Of
    // every temporary this crate stages, THIS one is the finding's subject:
    // the decrypted wallet, in the clear, sitting on disk while the owner is
    // set, the bytes are read back, the document is decoded and compared and
    // the destination is checked through its handle. Owner-only permissions
    // say who may read it; they say nothing about whether it is still there
    // after the process that made it has gone. See `fs_atomic::stage_volatile`
    // for what that does and does not promise -- in particular that it is not
    // a guarantee across an unclean shutdown.
    let mut staged = fs_atomic::stage_volatile(&wallet_path, &plain)
        .map_err(|e| unchanged(format!("the plaintext wallet could not be staged: {e}")))?;
    drop(plain);
    let checked = staged
        .set_owner(owner)
        .map_err(|e| format!("the plaintext wallet's owner could not be set: {e}"))
        .and_then(|()| fault(FaultPoint::TempWrite))
        .and_then(|()| {
            let back = staged
                .read_back()
                .map_err(|e| format!("the staged wallet could not be read back: {e}"))?;
            let reread = WalletDocument::decode(&back)
                .map_err(|e| format!("the staged wallet did not decode: {e:?}"))?;
            if reread != doc {
                return Err("the staged wallet did not read back as the source".into());
            }
            fault(FaultPoint::TempVerify)
        })
        .and_then(|()| fault(FaultPoint::BeforeRename))
        // THE BINDING CHECK, IMMEDIATELY BEFORE THE BYTES ARE INSTALLED
        // (Codex Cycle 13: the earlier refusal "does not bind the subsequent
        // plaintext install to the checked destination").
        //
        // The check above the acknowledgement is still there and still matters
        // -- an operator about to type a passphrase is the only person who can
        // still choose somewhere else. It is not binding, because it resolves a
        // path and the install resolves it again. This one asks the same
        // question of the DIRECTORY HANDLE the install itself will use, which
        // `stage` opened before the temporary file existed and has held ever
        // since. There is no second lookup left between this answer and the
        // install.
        .and_then(|()| {
            #[cfg(windows)]
            if let Some(dir) = staged.destination_dir() {
                if let Some(reason) =
                    super::migrate::unsafe_plaintext_destination_handle(dir, &wallet_path)
                {
                    return Err(reason);
                }
            }
            Ok(())
        });
    if let Err(reason) = checked {
        // The staged temp holds plaintext keys: removed on every handled error.
        staged.abandon();
        return Err(unchanged(reason));
    }
    // `commit` CHECKS THAT THE FILE IT INSTALLS IS THE FILE READ BACK ABOVE,
    // and removes its own temp on failure, by identity. This was a
    // `remove_file` by name here; see `fs_atomic::FileId`. Removing by name
    // after a substitution would have deleted another process's file, and the
    // read-back above would have verified bytes that were never installed.
    if let Err(e) = staged.commit() {
        return Err(unchanged(format!(
            "the plaintext wallet could not be put in place: {e}"
        )));
    }

    // --- from here the wallet is plaintext: nothing is undone automatically ---
    let unverified = |reason: String| DecryptError::Unverified {
        reason,
        backup: backup.clone(),
    };
    fs_atomic::sync_parent(&wallet_path)
        .map_err(|e| e.to_string())
        .and_then(|()| fault(FaultPoint::AfterRename))
        .map_err(unverified)?;
    let installed = store::read_regular(&wallet_path)
        .map_err(|e| format!("the installed wallet could not be read: {e:?}"))
        .and_then(|bytes| {
            WalletDocument::decode(&bytes)
                .map_err(|e| format!("the installed wallet did not decode: {e:?}"))
        })
        .and_then(|reread| {
            if reread == doc {
                Ok(())
            } else {
                Err("the installed wallet is not the source".into())
            }
        })
        .and_then(|()| fault(FaultPoint::FinalCheck));
    installed.map_err(unverified)?;
    Ok(Outcome::Decrypted { backup })
}

/// Write the encrypted backup: a new file (never a replacement, never through
/// a symlink), 0600 and the wallet's owner, `fsync`ed with its directory, read
/// back — the same bytes, which `verify` then checks. A backup this call
/// created and could not complete is removed; a completed one never is.
fn write_backup(
    path: &Path,
    bytes: &[u8],
    owner: Option<(u32, u32)>,
    verify: impl FnOnce(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    // CREATED INSIDE A HANDLE ON ITS DIRECTORY (cycle 15, Codex Cycle 14
    // Priority 1). This was `fs_atomic::create_private(path)`, a pathname
    // create: every ancestor of `path` was resolved again at this moment, so a
    // junction swapped into the path between the destination check and here
    // would have put the recovery copy somewhere else. `wallet encrypt`'s
    // plaintext backup was corrected in cycle 14 and this one -- the ENCRYPTED
    // recovery copy, which is the only copy of the key material once
    // decryption completes -- was not.
    //
    // The same helper, not a second copy of it: two implementations of one
    // policy is a defect waiting for one of them to be edited.
    //
    // CYCLE 16: AND THE SAME HANDLE FOR ALL FOUR STEPS. The helper resolved
    // the directory name itself, so the create, the directory `fsync` and the
    // cleanup each worked from their own lookup of it. The handle is opened
    // once here and held until this function returns.
    let destination = super::migrate::open_destination_dir(path, "encrypted backup")?;
    let mut f = super::migrate::create_backup_file_in(&destination, path, "encrypted backup")?;
    // AND IT CANNOT OUTLIVE THIS PROCESS UNTIL IT IS A BACKUP. The same
    // argument as `migrate.rs::write_backup`, and here it is sharper: this
    // copy is THE ONLY COPY of the key material once decryption completes, so
    // a partial file at this name is not merely useless, it is the thing the
    // participant would restore from. Cleared below, after the readback and
    // the caller's own verification have both passed.
    let marked = fs_atomic::cannot_outlive_process(&f)
        .map_err(|e| format!("the encrypted backup could not be protected against a crash: {e}"))?;
    let result = (|| -> Result<(), String> {
        fs_atomic::set_owner(&f, owner).map_err(|e| format!("its owner could not be set: {e}"))?;
        fault(FaultPoint::BackupWrite)?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        super::migrate::sync_destination_dir(&destination, path).map_err(|e| e.to_string())?;
        let mut back = Vec::new();
        f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        f.read_to_end(&mut back).map_err(|e| e.to_string())?;
        fault(FaultPoint::BackupVerify)?;
        if back != bytes {
            return Err("it did not read back as written".into());
        }
        verify(&back)?;
        // VERIFIED -- SO NOW IT MAY SURVIVE. Last, and only on the success
        // path.
        if marked {
            fs_atomic::may_outlive_process(&f)
                .map_err(|e| format!("it was written and verified, but could not be kept: {e}"))?;
        }
        Ok(())
    })();
    if let Err(reason) = result {
        // REMOVED THROUGH THE HANDLE THAT CREATED IT (cycle 15, Codex Cycle 14
        // Priority 1: "decryption recovery-copy cleanup still uses pathname
        // deletion").
        //
        // This was `drop(f)` followed by `remove_file(path)`: the handle that
        // identified the object was released FIRST, and the removal was then a
        // fresh lookup of a name this process had just proved it could not
        // finish writing. Anything that took that name in between was what got
        // deleted. The same ordering defect was found and fixed in
        // `fs_atomic::commit_no_replace` in cycle 14; this copy was missed.
        //
        // The deletion is requested through `f` and takes effect when `f` is
        // dropped inside the helper, so there is no window and no name.
        super::migrate::remove_by_handle(f, path);
        return Err(format!(
            "the encrypted backup {} could not be completed: {reason}",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "decrypt_tests.rs"]
mod tests;
