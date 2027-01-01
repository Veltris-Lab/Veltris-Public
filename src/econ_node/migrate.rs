//! `veltris-node wallet encrypt`: an existing plaintext wallet to an encrypted
//! one (M-13 Stage 5, docs/wallet/Wallet-Encryption-Design.md §9.1–§9.2).
//!
//! Explicit only: nothing else migrates. The wallet file's form and the
//! `[wallet]` policy in `node.toml` are the whole durable state — no journal —
//! and every state an interruption can leave is one the node refuses to start
//! from, and this command can finish:
//!
//! | policy | wallet file | what this command does |
//! |---|---|---|
//! | `none` | plaintext | migrate, then set `passphrase` (A) |
//! | absent, legacy network | plaintext | migrate, then add `[wallet]` (B) |
//! | `passphrase` | encrypted | nothing: already encrypted (C) |
//! | `passphrase` | plaintext | migrate; the policy is already right (D) |
//! | `none`, or absent on a legacy network | encrypted | an interrupted migration: unlock, then set `passphrase` (E) |
//! | anything else | | refuse |
//!
//! A migration writes, in order: a byte-for-byte plaintext backup (verified),
//! the encrypted wallet (staged, read back and compared, renamed, reopened from
//! disk with the passphrase and compared again), then the policy — by a
//! text-preserving edit of `node.toml`, verified through the real parser. The
//! wallet lock is held throughout. Nothing is deleted except temporary files
//! this command created; the plaintext backup is never deleted.

use std::path::{Path, PathBuf};

use super::config::{ConfigError, NodeConfig, WalletEncryption, WalletSettings};
use super::profile::NetworkProfile;
use super::wallet_policy::{self, WalletFile};
use crate::econ_wallet_store::{
    self as store, Passphrase, WalletCipher, WalletDocument, WalletLock, WalletStoreError,
};
use crate::fs_atomic::{self, Existing};

/// The exact phrase an operator types at a terminal to acknowledge the
/// plaintext backup.
pub const ACKNOWLEDGEMENT_PHRASE: &str = "write plaintext backup";

/// The default backup name's prefix, in the wallet's directory; a UTC
/// timestamp `yyyymmddThhmmssZ` follows.
pub const BACKUP_PREFIX: &str = "wallet.vwlt.plaintext-backup-";

/// How the command talks to the operator: shown text, the acknowledgement,
/// and the two kinds of passphrase. The CLI implements it with the terminal
/// and the Stage-4 credential sources; tests implement it directly.
pub trait MigrationIo {
    /// Show `text` to the operator.
    fn notice(&mut self, text: &str);
    /// Acknowledge that a plaintext backup is about to be written to
    /// `backup`. An error refuses the migration, with nothing written.
    fn acknowledge(&mut self, backup: &Path) -> Result<(), String>;
    /// The new passphrase to encrypt with (12–1,024 bytes).
    fn new_passphrase(&mut self) -> Result<Passphrase, String>;
    /// The existing encrypted wallet's passphrase (an interrupted migration).
    fn unlock_passphrase(&mut self) -> Result<Passphrase, String>;
}

/// Options from the command line.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// `--plaintext-backup PATH`, instead of the default name.
    pub backup: Option<PathBuf>,
}

/// Which plaintext source state a migration started from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// `[wallet] encryption = "none"` (A).
    NonePolicy,
    /// No `[wallet]` table, on a network allowed the legacy exception (B).
    Legacy,
    /// `encryption = "passphrase"` already, plaintext file (D).
    PassphrasePolicy,
}

/// What the command did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// The wallet was encrypted and the policy recorded.
    Encrypted {
        /// The source state.
        source: Source,
        /// The plaintext backup.
        backup: PathBuf,
        /// Whether `node.toml` was changed (not for D).
        config_changed: bool,
    },
    /// Already encrypted with the `passphrase` policy: nothing was done.
    AlreadyEncrypted,
    /// An interrupted migration was completed: the encrypted wallet unlocked,
    /// and the policy was recorded.
    Resumed,
}

/// Why the command stopped. Neither variant carries a secret.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MigrateError {
    /// Refused, or failed, with the wallet file unchanged. `backup` names a
    /// completed plaintext backup if one was written.
    Unchanged {
        /// Why.
        reason: String,
        /// A completed plaintext backup, if any.
        backup: Option<PathBuf>,
    },
    /// The encrypted wallet is in place but the migration did not complete.
    /// The node refuses to start until it does.
    Incomplete {
        /// Why.
        reason: String,
        /// The plaintext backup.
        backup: Option<PathBuf>,
        /// Whether running the command again (with the new passphrase)
        /// finishes it — true once the encrypted wallet verified.
        resumable: bool,
    },
}

impl core::fmt::Display for MigrateError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            MigrateError::Unchanged { reason, backup } => {
                write!(f, "{reason}. The wallet was not changed.")?;
                if let Some(b) = backup {
                    write!(
                        f,
                        " A plaintext backup was already written to {}; it holds every \
                         key unencrypted and is not deleted.",
                        b.display()
                    )?;
                }
                Ok(())
            }
            MigrateError::Incomplete {
                reason,
                backup,
                resumable,
            } => {
                write!(
                    f,
                    "the migration did NOT complete: {reason}. wallet.vwlt is now \
                     encrypted, and node.toml does not say `passphrase`, so the node \
                     refuses to start."
                )?;
                if *resumable {
                    write!(
                        f,
                        " Run `veltris-node wallet encrypt` again, with the new passphrase, \
                         to finish."
                    )?;
                } else {
                    write!(
                        f,
                        " The installed encrypted wallet could not be verified against the \
                         original: operator recovery is required. Do not delete the \
                         plaintext backup; restoring it is the manual recovery path."
                    )?;
                }
                if let Some(b) = backup {
                    write!(f, " The plaintext backup is {}.", b.display())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for MigrateError {}

fn refuse(reason: impl Into<String>) -> MigrateError {
    MigrateError::Unchanged {
        reason: reason.into(),
        backup: None,
    }
}

/// What a source state calls for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Plan {
    /// Migrate a plaintext wallet.
    Migrate(Source),
    /// Already done.
    AlreadyEncrypted,
    /// Finish an interrupted migration.
    Resume,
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
        (_, F::Missing) => Err(
            "there is no wallet file to encrypt; a new encrypted wallet is created by \
             `veltris-node init --wallet-encryption passphrase`"
                .into(),
        ),
        (Some(E::None), F::Plaintext) => Ok(Plan::Migrate(Source::NonePolicy)),
        (Some(E::Passphrase), F::Plaintext) => Ok(Plan::Migrate(Source::PassphrasePolicy)),
        (None, F::Plaintext) if profile.legacy_plaintext_wallet => {
            Ok(Plan::Migrate(Source::Legacy))
        }
        (None, F::Plaintext) => Err(format!(
            "node.toml has no [wallet] encryption setting, and on {} there is no \
             legacy exception: set `[wallet] encryption` explicitly first",
            profile.id
        )),
        (Some(E::Passphrase), F::Encrypted) => Ok(Plan::AlreadyEncrypted),
        (Some(E::None), F::Encrypted) => Ok(Plan::Resume),
        (None, F::Encrypted) if profile.legacy_plaintext_wallet => Ok(Plan::Resume),
        (None, F::Encrypted) => Err(format!(
            "the wallet is encrypted, node.toml has no [wallet] encryption setting, and \
             on {} there is no legacy exception",
            profile.id
        )),
    }
}

/// Where a test may make a migration fail, to simulate an interruption there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FaultPoint {
    /// After the acknowledgement and passphrase, before the backup.
    BeforeBackup,
    /// After the backup file was created, before it was complete.
    BackupWrite,
    /// The backup did not read back as written.
    BackupVerify,
    /// After the backup, before the encrypted temp.
    AfterBackup,
    /// After the encrypted temp was created, before it was complete.
    TempWrite,
    /// The encrypted temp did not read back as the source.
    TempVerify,
    /// After the temp verified, before the rename.
    BeforeRename,
    /// Immediately after the rename.
    AfterRename,
    /// The final reopen from disk did not verify.
    FinalReopen,
    /// The policy edit could not be staged.
    ConfigWrite,
    /// The reloaded configuration did not verify.
    ConfigReload,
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

/// The plaintext-backup warning, shown before the acknowledgement and again
/// after success.
pub fn backup_warning(backup: &Path) -> String {
    format!(
        "This writes a PLAINTEXT backup of the wallet to:\n  {}\n\
         It holds every private key unencrypted and is exactly as sensitive as the \
         wallet is now. Veltris never deletes it and cannot securely erase it: \
         deleting a file does not remove copies on SSDs, journaling or copy-on-write \
         filesystems, snapshots or backups. Earlier copies of the plaintext wallet \
         stay plaintext. If plaintext key material may already have been exposed, \
         the remedy is new keys and moving the funds, not encryption. Keep the \
         backup offline, or destroy it under your own policy.",
        backup.display()
    )
}

/// Encrypt the wallet of the initialised data directory `data_dir`, or finish
/// an interrupted migration, or report that it is already encrypted.
pub fn encrypt(
    data_dir: &Path,
    opts: &Options,
    io: &mut dyn MigrationIo,
) -> Result<Outcome, MigrateError> {
    // --- the state, from node.toml and the wallet file, without a secret ---
    let config_path = NodeConfig::path_in(data_dir);
    let config_owner = match fs_atomic::existing(&config_path).map_err(|e| refuse(e.to_string()))? {
        Existing::Missing => {
            return Err(refuse(format!(
                "{} has not been initialised (no node.toml); there is no wallet to \
                 encrypt. Use `veltris-node init`",
                data_dir.display()
            )));
        }
        Existing::Other => return Err(refuse("node.toml is not a regular file")),
        Existing::File { owner, .. } => owner,
    };
    let text = read_config_text(&config_path)?;
    let original = NodeConfig::from_toml(&text).map_err(|e| refuse(e.to_string()))?;
    let mut config = original.clone();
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
    let plan = plan(original.wallet_encryption(), &profile, file).map_err(refuse)?;
    if plan == Plan::AlreadyEncrypted {
        return Ok(Outcome::AlreadyEncrypted);
    }
    let owner = ownership(
        effective_uid(),
        wallet_owner.expect("a classified wallet file exists"),
        config_owner,
    )
    .map_err(refuse)?;

    // The policy edit is built and verified before anything is written, so a
    // node.toml this command cannot change safely is refused up front.
    let candidate = policy_candidate(&text, &original).map_err(refuse)?;

    // --- under the wallet lock from here on ---
    let _lock = WalletLock::acquire(&wallet_path).map_err(|e| match e {
        WalletStoreError::LockContention(_) => refuse(
            "the wallet is in use — a node (or another command) holds its lock. Stop \
             the node first",
        ),
        other => refuse(format!("the wallet lock could not be taken: {other:?}")),
    })?;
    // The file is classified again under the lock: it must still be what the
    // plan was made for.
    let again = wallet_policy::wallet_file(&wallet_path).map_err(|e| refuse(e.to_string()))?;
    if again != file {
        return Err(refuse("the wallet file changed while the command started"));
    }

    match plan {
        Plan::Resume => resume(&config_path, &text, candidate, &wallet_path, &profile, io),
        Plan::Migrate(source) => migrate(
            source,
            &config_path,
            &text,
            candidate,
            &wallet_path,
            &profile,
            owner,
            opts,
            io,
        ),
        Plan::AlreadyEncrypted => Ok(Outcome::AlreadyEncrypted),
    }
}

/// State E: unlock the encrypted wallet (one derivation), check it, and record
/// the policy. The wallet is not rewritten and no backup is made.
fn resume(
    config_path: &Path,
    text: &str,
    candidate: Option<String>,
    wallet_path: &Path,
    profile: &NetworkProfile,
    io: &mut dyn MigrationIo,
) -> Result<Outcome, MigrateError> {
    let Some(candidate) = candidate else {
        return Err(refuse(
            "nothing to resume: the policy is already `passphrase`",
        ));
    };
    io.notice(
        "wallet.vwlt is encrypted but node.toml does not say `passphrase`: an \
         interrupted migration. Unlocking the wallet to finish it.",
    );
    let passphrase = io.unlock_passphrase().map_err(refuse)?;
    let (doc, _cipher) = store::load_encrypted_for(
        wallet_path,
        profile.address_network,
        profile.chain_id,
        &passphrase,
    )
    .map_err(|e| match e {
        WalletStoreError::BadPassword => refuse(
            "the passphrase did not open the wallet (wrong passphrase, or the file was \
             modified); node.toml was not changed",
        ),
        other => refuse(format!(
            "the encrypted wallet could not be opened: {other:?}"
        )),
    })?;
    drop(passphrase);
    if doc.network != profile.address_network || doc.chain_id != profile.chain_id {
        return Err(refuse(
            "the encrypted wallet is for another network or chain",
        ));
    }
    install_config(config_path, text, &candidate).map_err(|reason| MigrateError::Incomplete {
        reason,
        backup: None,
        resumable: true,
    })?;
    Ok(Outcome::Resumed)
}

/// States A, B and D.
#[allow(clippy::too_many_arguments)]
/// Where the plaintext backup goes, and whether this command has to make that
/// place safe before it uses it.
///
/// WHY THIS IS A TYPE AND NOT A PATH (Codex Cycle 12: "never relies on a
/// warning for directory integrity"). The default destination is the wallet's
/// own directory, and that directory may admit other accounts. Cycle 12 could
/// not refuse it -- refusing `wallet encrypt` leaves the participant on a
/// plaintext wallet, which is worse than the exposure -- so it exempted the
/// case and printed a notice. The exemption was right and the remedy was not:
/// the plaintext backup's own access-control list kept it unreadable, and
/// nothing stopped an account the directory admits from deleting or REPLACING
/// it. A replaced backup is the one an operator restores.
///
/// So there are two destinations, not one, and they need different treatment.
pub(crate) enum BackupPlan {
    /// A path the operator named with `--plaintext-backup`, or the wallet's own
    /// directory when that directory is verifiably private. Checked by
    /// `unsafe_backup_destination` and `unverifiable_or_permissive_parent`, and
    /// written to directly.
    AsNamed(PathBuf),
    /// The wallet's directory admits other accounts. The backup goes into a
    /// directory this command creates inside it, with an owner-only protected
    /// access-control list, verified by reading it back.
    SecuredDir { dir: PathBuf, file: PathBuf },
}

impl BackupPlan {
    pub(crate) fn decide(wallet_path: &Path, opts: &Options) -> BackupPlan {
        if let Some(p) = &opts.backup {
            return BackupPlan::AsNamed(p.clone());
        }
        let parent = wallet_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_path_buf();
        let name = format!("{BACKUP_PREFIX}{}", utc_stamp());
        // A DESTINATION IS SECURED ONLY WHEN IT NEEDS TO BE. On a private
        // wallet directory -- which is every correctly installed participant --
        // the backup lands exactly where it always has, under the name it
        // always had. Changing that for everyone to fix a case that affects
        // some would be a worse trade than the one being fixed.
        if wallet_directory_is_permissive(wallet_path).is_some() {
            let dir = parent.join(format!("{name}.d"));
            let file = dir.join(&name);
            return BackupPlan::SecuredDir { dir, file };
        }
        BackupPlan::AsNamed(parent.join(name))
    }

    /// The file the plaintext backup is written to.
    pub(crate) fn file(&self) -> &Path {
        match self {
            BackupPlan::AsNamed(p) => p,
            BackupPlan::SecuredDir { file, .. } => file,
        }
    }

    /// The directory this command will create, when there is one.
    pub(crate) fn private_dir(&self) -> Option<&Path> {
        match self {
            BackupPlan::AsNamed(_) => None,
            BackupPlan::SecuredDir { dir, .. } => Some(dir),
        }
    }

    /// Does this plan make its own destination private, rather than requiring
    /// an existing directory to be shown private?
    pub(crate) fn secures_its_own_destination(&self) -> bool {
        self.private_dir().is_some()
    }

    /// Create the destination, PROVE it is private, and HAND BACK THE HANDLE
    /// IT WAS PROVEN THROUGH -- or change nothing.
    ///
    /// Called after the acknowledgement, so an operator who refuses is left
    /// with nothing created, and before the backup, so a failure happens while
    /// the wallet is still the only copy.
    ///
    /// CYCLE 16, PRIORITY 1: "KEEP THE VERIFIED BACKUP DESTINATION HANDLE
    /// THROUGHOUT CREATION, READBACK AND CLEANUP."
    ///
    /// This returned `()`, and the handle that the verification was done
    /// through was closed on the way out. `write_backup` then opened the same
    /// NAME again to create the file in it. So the destination was resolved
    /// from its name three times over -- created, verified, written -- and the
    /// verification was a fact about whatever the name denoted at that
    /// instant, not about the directory the plaintext went into. It is the
    /// same shape Codex held against `decrypt` in cycle 14 ("the check did
    /// not bind the install"), which was fixed there and left here.
    ///
    /// WHAT THE RETURNED HANDLE BINDS, BY VARIANT, stated separately because
    /// the two are NOT equally bound:
    ///
    ///   * `SecuredDir`: fully. The directory is created, the handle is
    ///     opened, the permissions are read back THROUGH THAT HANDLE, and the
    ///     same handle roots the create, the write, the readback and the
    ///     cleanup. There is no second lookup anywhere in the chain.
    ///   * `AsNamed`: partly, and the gap is named rather than glossed. The
    ///     handle roots the create, write, readback and cleanup, so those four
    ///     share one object. The earlier policy checks
    ///   * `AsNamed`: FULLY, AS OF CYCLE 17. This paragraph used to say the
    ///     gap was left open -- "the earlier policy checks still resolve the
    ///     path themselves, so CHECK -> CREATE is not bound for an
    ///     operator-named destination" -- and Codex Cycle 16 restated it as a
    ///     requirement: *"Bind the remaining destination checks to the handle
    ///     used for creation."* The handle is now opened FIRST and
    ///     [`backup_destination_refused_from_handle`] judges THAT, including
    ///     the nominal half of the policy, which it applies to the path the
    ///     kernel reports for the object rather than to the string that was
    ///     typed. The pathname checks before the acknowledgement remain,
    ///     because an operator about to type an acknowledgement phrase is the
    ///     only person who can still choose somewhere else; they are no
    ///     longer the LAST word.
    ///
    /// WHICH DESTINATIONS ARE ALLOWED IS UNCHANGED, except where the typed
    /// path and the opened object are different places -- and there, the old
    /// answer was about the wrong object. Codex's requirement 9 (encryption
    /// keeps working for legacy installations) is why the wallet's own
    /// directory stays exempt.
    #[cfg(windows)]
    pub(crate) fn prepare(&self, wallet_path: &Path) -> Result<std::fs::File, String> {
        match self {
            BackupPlan::AsNamed(p) => {
                let dir = open_destination_dir(p, "plaintext backup")?;
                if let Some(reason) = backup_destination_refused_from_handle(&dir, p, wallet_path) {
                    return Err(reason);
                }
                Ok(dir)
            }
            // NOT JUDGED AGAIN, AND THAT IS NOT AN OMISSION. This directory
            // did not exist a moment ago: `create_private_dir_verified`
            // created it with an owner-only protected descriptor and read
            // that back THROUGH the handle it returns. There is no earlier
            // check for a later one to diverge from, and the nominal policy
            // is about its parent -- the wallet's own directory, which is
            // exempt for the reason above.
            BackupPlan::SecuredDir { dir, .. } => create_private_dir_verified(dir),
        }
    }

    /// NOT HANDLE-BOUND OFF WINDOWS, and that is a limitation, not a design.
    ///
    /// Binding a create to a directory handle needs `openat`, which the
    /// standard library does not expose; reaching for `libc` here would add
    /// native surface this cycle is not adding for a platform this finding is
    /// not about. The Unix path keeps its existing guard -- a 0700 directory
    /// and an `O_CREAT|O_EXCL` create that does not follow a link -- and the
    /// `()` says plainly that there is no handle to carry.
    #[cfg(not(windows))]
    pub(crate) fn prepare(&self, _wallet_path: &Path) -> Result<(), String> {
        match self {
            BackupPlan::AsNamed(_) => Ok(()),
            BackupPlan::SecuredDir { dir, .. } => create_private_dir_verified(dir),
        }
    }
}

/// Create `dir` private to this account and read back that it is.
///
/// A FAILURE REMOVES WHAT IT MADE. The directory is empty at every point
/// below -- no plaintext exists outside the wallet yet -- so removing it loses
/// nothing and leaves no half-built shelter for a later run to adopt.
#[cfg(windows)]
fn create_private_dir_verified(dir: &Path) -> Result<std::fs::File, String> {
    crate::win_private::create_private_dir(dir).map_err(|e| {
        format!(
            "{} could not be created as a directory private to you ({e}). Nothing was \
             written and the wallet is unchanged",
            dir.display()
        )
    })?;
    let undo = |reason: String| -> String {
        let _ = std::fs::remove_dir(dir);
        reason
    };
    let user = crate::win_private::current_user()
        .map_err(|e| undo(format!("this account's own identity could not be read ({e}), so {} could not be shown to be private to you. Nothing was written", dir.display())))?;
    // ONE HANDLE, OPENED HERE, THAT EVERYTHING AFTERWARDS USES (cycle 16).
    //
    // This was `observe_dir(dir, &user)`, which opens the directory by name,
    // reads the facts, and closes it again -- so the facts below were about a
    // lookup that no longer existed by the time the backup was written. The
    // handle is now opened once, answers every question below, and is returned
    // to the caller to root the create, the write, the readback and the
    // cleanup.
    let probe = crate::win_nt::open_dir(dir).map_err(|e| {
        undo(format!(
            "{} was created but could not then be opened ({e}), so it has NOT been shown \
             to be private to you. Nothing was written and the wallet is unchanged",
            dir.display()
        ))
    })?;
    let o = crate::win_private::observe_dir_from_handle(&probe, &user).map_err(|e| {
        undo(format!(
            "{} was created but its permissions could not be read back ({e}), so it has NOT \
             been shown to be private to you. Nothing was written and the wallet is unchanged",
            dir.display()
        ))
    })?;
    // READ BACK, IN THE ORDER THAT MATTERS. `protected` first: it is the whole
    // reason this directory exists, and a filesystem that accepted the
    // descriptor and dropped the bit would otherwise pass every other check
    // here and collect its parent's entries later.
    if !o.protected {
        return Err(undo(format!(
            "{} was created but does not read back as protected from inheriting its \
             parent's permissions, so it would collect them the next time they are \
             propagated. Nothing was written and the wallet is unchanged",
            dir.display()
        )));
    }
    if o.reparse {
        return Err(undo(format!(
            "{} reads back as a junction or symbolic link, which is not what was created \
             there. Nothing was written and the wallet is unchanged",
            dir.display()
        )));
    }
    if o.unclassified_aces > 0 {
        return Err(undo(format!(
            "{} of the access-control entries on {} are of a kind this check cannot \
             classify, so it has not been shown to be private to you. Nothing was written \
             and the wallet is unchanged",
            o.unclassified_aces,
            dir.display()
        )));
    }
    if !o.foreign_grants.is_empty() {
        return Err(undo(format!(
            "{} was created but grants access to {}, which is not what was asked for. \
             Nothing was written and the wallet is unchanged",
            dir.display(),
            o.foreign_grants.join(", ")
        )));
    }
    Ok(probe)
}

#[cfg(unix)]
fn create_private_dir_verified(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{} could not be created: {e}", dir.display()))?;
    let mode = std::fs::metadata(dir)
        .map_err(|e| format!("{} could not be read back: {e}", dir.display()))?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        let _ = std::fs::remove_dir(dir);
        return Err(format!(
            "{} reads back as mode {mode:o}, which grants group or other access. Nothing \
             was written",
            dir.display()
        ));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn create_private_dir_verified(dir: &Path) -> Result<(), String> {
    Err(format!(
        "{} cannot be created as a private directory on this platform, and a plaintext \
         backup is not written to a destination whose permissions cannot be established",
        dir.display()
    ))
}

fn migrate(
    source: Source,
    config_path: &Path,
    text: &str,
    candidate: Option<String>,
    wallet_path: &Path,
    profile: &NetworkProfile,
    owner: Option<(u32, u32)>,
    opts: &Options,
    io: &mut dyn MigrationIo,
) -> Result<Outcome, MigrateError> {
    let (net, chain_id) = (profile.address_network, profile.chain_id);
    // One snapshot: the backup is these bytes, and the document encrypted is
    // decoded from these bytes.
    let bytes = store::read_regular(wallet_path).map_err(|e| refuse(format!("{e:?}")))?;
    let doc = WalletDocument::decode(&bytes).map_err(|e| refuse(format!("{e:?}")))?;
    if doc.network != net || doc.chain_id != chain_id {
        return Err(refuse("the wallet is for another network or chain"));
    }

    let plan = BackupPlan::decide(wallet_path, opts);
    let backup = plan.file().to_path_buf();
    if !matches!(
        fs_atomic::existing(&backup).map_err(|e| refuse(e.to_string()))?,
        Existing::Missing
    ) {
        return Err(refuse(format!(
            "{} already exists; a plaintext backup never replaces anything{}",
            backup.display(),
            if opts.backup.is_none() {
                " (the default name carries the time to the second: run the command \
                 again in a moment, or choose a path with --plaintext-backup)"
            } else {
                ""
            }
        )));
    }
    // THE DESTINATION, BEFORE ANYTHING IS WRITTEN AND BEFORE THE OPERATOR IS
    // ASKED TO ACKNOWLEDGE IT. A location that would publish the plaintext
    // wallet is refused here rather than warned about after the bytes are in
    // it — which is what used to happen, on Unix only, from
    // `permissive_parent` below.
    //
    // ALSO SKIPPED FOR A DESTINATION THIS COMMAND CREATES. This check asks
    // whether an EXISTING directory is a sensible place for keys, and the
    // first thing it does is refuse a directory that is not there yet -- which
    // is every secured destination, by construction. Caught by MG610, which
    // failed with "is not an existing directory": the first version of this
    // cycle gated only the permission check and left the name check running.
    //
    // Nothing is lost by skipping it. Its three questions are already answered
    // for this plan: the destination cannot already exist (`create_private_dir`
    // is CREATE_NEW and refuses an existing name), it cannot be a link to
    // somewhere else (it is created, not found), and its `published_location`
    // test exempts the wallet's own directory anyway -- which is the only
    // place a secured destination is ever put.
    if !plan.secures_its_own_destination()
        && let Some(reason) = unsafe_backup_destination(&backup, wallet_path)
    {
        return Err(refuse(reason));
    }
    // AND THE DESTINATION'S ACTUAL PERMISSIONS, not just its name. On Windows
    // this reads the directory's access-control list and refuses a directory
    // that admits another account or that could not be inspected at all; see
    // `unverifiable_or_permissive_parent`. Before the acknowledgement and
    // before the passphrase, for the same reason as the check above. Added
    // 2026-12-02: until then no platform but Unix looked at the directory,
    // and Unix only warned.
    //
    // SKIPPED FOR A DESTINATION THIS COMMAND IS ABOUT TO CREATE PRIVATELY.
    // There is nothing to inspect yet, and what replaces the inspection is
    // stronger than it: the directory is made with an owner-only protected
    // access-control list and then READ BACK through its own handle before a
    // byte of plaintext is written into it. A check that asks "is this place
    // safe?" is weaker than one that makes it safe and then proves it.
    if !plan.secures_its_own_destination()
        && let Some(reason) = unverifiable_or_permissive_parent(&backup, wallet_path)
    {
        return Err(refuse(reason));
    }
    // AND THE CASE THE CHECK ABOVE EXEMPTS: the wallet's own directory, which
    // is the DEFAULT backup destination. Refusing it would block the command
    // that encrypts the wallet and leave the operator on a plaintext one, so
    // it is a notice — and it names the wallet's directory, because that is
    // what is wrong.
    if let Some(warning) = wallet_directory_is_permissive(wallet_path) {
        io.notice(&warning);
    }
    // AND WHAT THIS COMMAND IS DOING ABOUT IT, which the notice above cannot
    // say because it is about the wallet's directory and this is about the
    // backup's. Until 2026-12-02 the notice was the whole response: the
    // plaintext backup went into the permissive directory beside the wallet,
    // its own access-control list kept it unreadable, and nothing stopped an
    // account the directory admits from deleting or REPLACING it -- a backup
    // an operator might one day restore.
    if let Some(dir) = plan.private_dir() {
        io.notice(&format!(
            "note: because that directory admits other accounts, the plaintext backup is \
             not written into it. It goes into\n  {}\nwhich this command creates for it, \
             readable only by you and not inheriting anything from its parent. The \
             directory is read back and checked before any plaintext is written; if it \
             cannot be shown to be private, nothing is written and the wallet is left \
             exactly as it is.",
            dir.display()
        ));
    }
    // And the two warnings, now also BEFORE the write: an operator who is
    // about to type the acknowledgement phrase is the one person who can
    // still choose somewhere else.
    if let Some(warning) = permissive_parent(&backup) {
        io.notice(&warning);
    }
    if let Some(warning) = volatile_backup_destination(&backup) {
        io.notice(&warning);
    }
    io.notice(&backup_warning(&backup));
    io.acknowledge(&backup).map_err(refuse)?;
    let passphrase = io.new_passphrase().map_err(refuse)?;
    if !passphrase.meets_setting_minimum() {
        return Err(refuse("a new passphrase must be 12 to 1,024 bytes"));
    }
    fault(FaultPoint::BeforeBackup).map_err(refuse)?;

    // --- the destination, made private and PROVEN private, before any
    // plaintext exists outside the wallet ---
    //
    // After the acknowledgement on purpose: an operator who refuses is left
    // with nothing created. Before the backup on purpose: a failure here
    // happens while the wallet is still the only copy, which is the one moment
    // when refusing costs nothing.
    // THE HANDLE IS HELD FROM HERE TO THE END OF `write_backup` (cycle 16).
    // It is the object the destination was verified through, and it is what
    // the backup is created in, written through, read back from and -- on
    // failure -- removed through. Dropped only when `write_backup` returns.
    let destination = plan.prepare(wallet_path).map_err(refuse)?;

    // --- the plaintext backup, complete and verified before the wallet is
    // touched ---
    write_backup(&destination, &backup, &bytes, &doc, owner, net, chain_id).map_err(refuse)?;
    drop(destination);
    let unchanged = |reason: String| MigrateError::Unchanged {
        reason,
        backup: Some(backup.clone()),
    };
    fault(FaultPoint::AfterBackup).map_err(unchanged)?;

    // --- the encrypted wallet: derivation #1, staged, read back, compared ---
    let cipher = WalletCipher::create(&passphrase).map_err(|e| unchanged(format!("{e:?}")))?;
    let sealed = doc
        .encode_encrypted(&cipher)
        .map_err(|e| unchanged(format!("{e:?}")))?;
    // STAGED SO THAT IT CANNOT OUTLIVE THIS PROCESS. The sealed wallet is not
    // plaintext, but it is the participant's key material and this temporary
    // is a second copy of it; the same argument as `decrypt.rs` applies, one
    // step weaker. See `fs_atomic::stage_volatile`.
    let mut staged = fs_atomic::stage_volatile(wallet_path, &sealed)
        .map_err(|e| unchanged(format!("the encrypted wallet could not be written: {e}")))?;
    let checked = staged
        .set_owner(owner)
        .map_err(|e| format!("the encrypted wallet's owner could not be set: {e}"))
        .and_then(|()| fault(FaultPoint::TempWrite))
        .and_then(|()| {
            let back = staged
                .read_back()
                .map_err(|e| format!("the encrypted wallet could not be read back: {e}"))?;
            let reread = WalletDocument::decode_encrypted_with(&back, net, chain_id, &cipher)
                .map_err(|e| format!("the encrypted wallet did not read back: {e:?}"))?;
            if reread != doc {
                return Err("the encrypted wallet did not read back as the source".into());
            }
            fault(FaultPoint::TempVerify)
        })
        .and_then(|()| fault(FaultPoint::BeforeRename));
    if let Err(reason) = checked {
        staged.abandon();
        return Err(unchanged(reason));
    }
    // `commit` CHECKS THAT THE FILE IT INSTALLS IS THE FILE READ BACK ABOVE,
    // and removes its own temp on failure, by identity. See
    // `fs_atomic::FileId`: this was a `remove_file` by name.
    if let Err(e) = staged.commit() {
        return Err(unchanged(format!(
            "the encrypted wallet could not be put in place: {e}"
        )));
    }

    // --- from here the wallet is encrypted: never undone automatically ---
    let incomplete = |reason: String, resumable: bool| MigrateError::Incomplete {
        reason,
        backup: Some(backup.clone()),
        resumable,
    };
    fs_atomic::sync_parent(wallet_path)
        .map_err(|e| e.to_string())
        .and_then(|()| fault(FaultPoint::AfterRename))
        .map_err(|r| incomplete(r, false))?;
    // Derivation #2: the installed file, from scratch, with the passphrase.
    let verified = match wallet_policy::wallet_file(wallet_path) {
        Ok(WalletFile::Encrypted) => {
            store::load_encrypted_for(wallet_path, net, chain_id, &passphrase)
                .map_err(|e| format!("the installed wallet did not reopen: {e:?}"))
                .and_then(|(reopened, _)| {
                    if reopened == doc {
                        Ok(())
                    } else {
                        Err("the installed wallet did not reopen as the source".into())
                    }
                })
                .and_then(|()| fault(FaultPoint::FinalReopen))
        }
        other => Err(format!(
            "the installed wallet is not classified encrypted: {other:?}"
        )),
    };
    drop(passphrase);
    verified.map_err(|r| incomplete(r, false))?;

    // --- the policy ---
    let config_changed = candidate.is_some();
    if let Some(candidate) = candidate {
        install_config(config_path, text, &candidate).map_err(|r| incomplete(r, true))?;
    }
    Ok(Outcome::Encrypted {
        source,
        backup,
        config_changed,
    })
}

/// Write the plaintext backup: a new file (never a replacement, never through
/// a symlink), 0600 and the wallet's owner, `fsync`ed with its directory, then
/// read back: the same bytes, decoding to the same document. A backup this
/// call created and could not complete is removed; a completed one never is.
/// Remove the object `f` refers to, consuming the handle.
///
/// On Windows the deletion is requested through the handle and takes effect
/// when `f` is dropped at the end of this function, so there is no name for a
/// substitution to redirect. Elsewhere there is no handle-bound equivalent in
/// use yet and the name is still what there is; the path is reported in the
/// caller's error either way.
#[cfg(windows)]
pub(crate) fn remove_by_handle(f: std::fs::File, _path: &Path) {
    let _ = crate::win_private::delete_by_handle(&f);
    drop(f);
}

#[cfg(not(windows))]
pub(crate) fn remove_by_handle(f: std::fs::File, path: &Path) {
    drop(f);
    let _ = std::fs::remove_file(path);
}

/// Create the plaintext backup INSIDE a handle on its directory.
///
/// WHY (Codex Cycle 13: *"The directory is created, observed, and used through
/// separate pathname lookups"*). `create_private_dir_verified` creates the
/// backup directory and reads its permissions back, and then this function
/// created the file inside it through a THIRD resolution of the same path. Each
/// step was about whatever its own lookup found.
///
/// The directory is now opened once, and the file is created relative to that
/// handle -- so the object whose permissions were verified is the object the
/// backup is written into. The policy about WHETHER a directory is an
/// acceptable destination is unchanged and still lives in `BackupPlan` and
/// `unsafe_plaintext_destination`: this changes how the destination is
/// addressed, not which destinations are allowed. Codex's requirement 9 is
/// that encryption keeps working for legacy installations with permissive
/// directories, and a new refusal here would break exactly that.
/// The destination directory, as much of it as the platform can hold onto.
#[cfg(windows)]
pub(crate) type DestinationDir = std::fs::File;
#[cfg(not(windows))]
pub(crate) type DestinationDir = ();

/// Open the directory a backup is going into, ONCE, for a destination this
/// command did not create.
///
/// Used by `BackupPlan::AsNamed` and by `decrypt`'s encrypted recovery copy.
/// Both write into a directory that already exists and whose policy checks
/// resolve the path themselves, so what this binds is CREATE, WRITE, READBACK
/// and CLEANUP to one object -- NOT the earlier check to that same object.
/// That is the honest extent of it, and the reason for the limit is in
/// [`BackupPlan::prepare`].
#[cfg(windows)]
pub(crate) fn open_destination_dir(path: &Path, what: &str) -> Result<DestinationDir, String> {
    let parent = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let handle = crate::win_nt::open_dir(parent).map_err(|e| {
        format!(
            "the directory for the {what} {} could not be opened ({e}). Nothing was written",
            path.display()
        )
    })?;
    // AND IT IS THE DIRECTORY THAT WAS NAMED (cycle 17, Codex Cycle 16:
    // "Destination checks followed by pathname reopening").
    //
    // WHAT THIS ESTABLISHES, EXACTLY. The checks a caller made before this
    // open resolved the same name separately; this is the one resolution
    // everything after it uses. Comparing what the KERNEL says the handle
    // holds against what the name resolves to NOW catches a redirection
    // installed between those earlier checks and this open: the two answers
    // come from different moments, so a swap in between makes them disagree
    // and this refuses.
    //
    // WHAT IT DOES NOT ESTABLISH, and the distinction matters more than the
    // check: a redirection installed BEFORE both would make both agree. A
    // path the operator typed has to be resolved at least once, and no amount
    // of comparing can turn one resolution into proof about an earlier
    // intention. What a plaintext destination additionally gets is
    // `backup_destination_refused_from_handle`, which judges the object this
    // handle holds -- its real location and its real access-control list --
    // rather than the spelling it was reached by.
    let real = crate::win_private::final_path_of(&handle).map_err(|e| {
        format!(
            "the directory for the {what} {} could not be identified from the handle \
             opened on it ({e}), so it has not been shown to be the directory that was \
             named. Nothing was written",
            path.display()
        )
    })?;
    let named = std::fs::canonicalize(parent).map_err(|e| {
        format!(
            "the directory for the {what} {} could not be resolved ({e}). Nothing was \
             written",
            path.display()
        )
    })?;
    if real != named {
        return Err(format!(
            "the directory for the {what} {} was opened as {} but that name now leads to \
             {} instead, so it changed while this command was looking at it. Nothing was \
             written",
            path.display(),
            real.display(),
            named.display()
        ));
    }
    Ok(handle)
}

#[cfg(not(windows))]
pub(crate) fn open_destination_dir(_path: &Path, _what: &str) -> Result<DestinationDir, String> {
    Ok(())
}

/// Create the backup file INSIDE the handle the destination was verified
/// through.
///
/// CYCLE 16. `create_backup_file(path, what)` stood here and did its own
/// `win_nt::split(path)` -- a FRESH resolution of the directory name, so the
/// handle it created the file in was not the handle anything had checked.
/// Cycle 13 had already moved the create inside a directory handle; what was
/// missing was that it be THE SAME ONE.
#[cfg(windows)]
pub(crate) fn create_backup_file_in(
    dir: &DestinationDir,
    path: &Path,
    what: &str,
) -> Result<std::fs::File, String> {
    let leaf = path
        .file_name()
        .ok_or_else(|| format!("the {what} {} has no file name", path.display()))?;
    crate::win_private::create_private_in(dir, leaf)
        .map_err(|e| format!("the {what} {} could not be created: {e}", path.display()))
}

#[cfg(not(windows))]
pub(crate) fn create_backup_file_in(
    _dir: &DestinationDir,
    path: &Path,
    what: &str,
) -> Result<std::fs::File, String> {
    fs_atomic::create_private(path)
        .map_err(|e| format!("the {what} {} could not be created: {e}", path.display()))
}

/// Flush the destination directory, so the backup's NAME is durable and not
/// merely its bytes.
///
/// NOT THROUGH THE HELD HANDLE, AND THE REASON IS THE PLATFORM, NOT A
/// SHORTCUT. The first version of this called `dir.sync_all()` on the
/// destination handle, which looked like the obvious way to use a handle one
/// is already holding. It is `FlushFileBuffers`, and on a DIRECTORY handle
/// opened for reading it returns `ERROR_ACCESS_DENIED` -- 23 migrate tests
/// failed with "Access is denied. (os error 5)" the first time this ran.
///
/// `fs_atomic::sync_dir` already said so: "Directories cannot be opened for
/// `fsync` on Windows; the rename itself is what the platform offers", and
/// its Windows arm is `Ok(())`. So on Windows there is NO directory flush to
/// bind to a handle -- there is no directory flush at all -- and routing a
/// no-op through the handle would have bought nothing even had it worked.
/// On Unix the flush is real and goes through its own open, which is the one
/// step of this chain that is not handle-rooted there; `openat` is what that
/// would need and the standard library does not offer it.
pub(crate) fn sync_destination_dir(_dir: &DestinationDir, path: &Path) -> std::io::Result<()> {
    fs_atomic::sync_parent(path)
}

/// Write the plaintext backup INSIDE the destination handle that was verified.
///
/// `destination` is `&File` on Windows -- the directory handle
/// [`BackupPlan::prepare`] proved private -- and `&()` elsewhere, where no
/// handle-bound create exists in the standard library. The parameter is
/// present on both so the call site cannot drift apart between platforms.
fn write_backup(
    destination: &DestinationDir,
    path: &Path,
    bytes: &[u8],
    doc: &WalletDocument,
    owner: Option<(u32, u32)>,
    net: crate::econ_address::AddressNetwork,
    chain_id: u32,
) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut f = create_backup_file_in(destination, path, "plaintext backup")?;
    // THE BACKUP CANNOT OUTLIVE THIS PROCESS UNTIL IT IS A BACKUP.
    //
    // A backup has no object to replace, so unlike a wallet it is created
    // directly at its final name -- which means that from this line until the
    // bytes are written, read back and decoded there is a file at the
    // recovery copy's own path that is NOT a recovery copy. An interruption
    // in that interval used to leave it there: empty, or partial, wearing the
    // name of the thing the participant would reach for. The error paths
    // below removed it; a crash has no error path.
    //
    // Marked here, cleared by `fs_atomic::may_outlive_process` only after the
    // decode comparison has passed. So the file either becomes a verified
    // recovery copy or it is not there at all, and the directive's
    // distinction between "an empty backup directory" and "a surviving
    // sensitive file" is decided in favour of the first.
    let marked = fs_atomic::cannot_outlive_process(&f)
        .map_err(|e| format!("the plaintext backup could not be protected against a crash: {e}"))?;
    let result = (|| -> Result<(), String> {
        fs_atomic::set_owner(&f, owner).map_err(|e| format!("its owner could not be set: {e}"))?;
        fault(FaultPoint::BackupWrite)?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        sync_destination_dir(destination, path).map_err(|e| e.to_string())?;
        let mut back = zeroize::Zeroizing::new(Vec::new());
        f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        f.read_to_end(&mut back).map_err(|e| e.to_string())?;
        fault(FaultPoint::BackupVerify)?;
        if &back[..] != bytes {
            return Err("it did not read back as written".into());
        }
        let decoded = WalletDocument::decode(&back).map_err(|e| format!("{e:?}"))?;
        if &decoded != doc || decoded.network != net || decoded.chain_id != chain_id {
            return Err("it did not decode to the wallet".into());
        }
        // VERIFIED -- SO NOW IT MAY SURVIVE. Last, and only on the success
        // path: everything above this line can fail, and if it does the file
        // is not a recovery copy and should not be on disk.
        if marked {
            fs_atomic::may_outlive_process(&f)
                .map_err(|e| format!("it was written and verified, but could not be kept: {e}"))?;
        }
        Ok(())
    })();
    if let Err(reason) = result {
        // REMOVED BY HANDLE, NOT BY NAME. Found while fixing the staging path
        // and not in the Codex list: this is the same defect
        // `fs_atomic::remove_our_temp` had -- a file created by this process,
        // cleaned up through its name after an error, so a substitution in the
        // directory between the create and the cleanup means this process
        // deletes a file it did not create. For a partial PLAINTEXT backup the
        // removal matters more than usual, which is why it is still attempted
        // on every failure; it just no longer has a name to be misdirected by.
        remove_by_handle(f, path);
        return Err(format!(
            "the plaintext backup {} could not be completed: {reason}",
            path.display()
        ));
    }
    Ok(())
}

/// Replace `node.toml` with `candidate`, provided it still holds `text`, then
/// reload it and check the policy.
fn install_config(path: &Path, text: &str, candidate: &str) -> Result<(), String> {
    if read_config_text(path).map_err(|e| e.to_string())? != text {
        return Err("node.toml changed while the command ran; it was not replaced".into());
    }
    fault(FaultPoint::ConfigWrite)?;
    fs_atomic::replace_config(path, candidate.as_bytes())
        .map_err(|e| format!("node.toml could not be replaced: {e}"))?;
    let reloaded = NodeConfig::load(path).map_err(|e| e.to_string())?;
    let expected = NodeConfig::from_toml(candidate).map_err(|e| e.to_string())?;
    fault(FaultPoint::ConfigReload)?;
    if reloaded != expected || reloaded.wallet_encryption() != Some(WalletEncryption::Passphrase) {
        return Err("node.toml did not reload with `passphrase`".into());
    }
    Ok(())
}

fn read_config_text(path: &Path) -> Result<String, MigrateError> {
    std::fs::read_to_string(path)
        .map_err(|e| refuse(format!("{}: {e}", ConfigError::Io("read config"))))
}

/// The policy transition as an edit of `node.toml`'s text, preserving
/// everything else byte for byte, or `None` when the policy is already
/// `passphrase`.
///
/// - `encryption = "none"` inside `[wallet]`: exactly that one value becomes
///   `"passphrase"`. The line must be the plain form `init` writes (optional
///   whitespace and trailing comment); exactly one such line must exist.
/// - No `[wallet]` table (legacy): `[wallet]` and the setting are appended.
///
/// The candidate is parsed by the real configuration parser and must equal the
/// original configuration with only the policy changed; anything else is
/// refused — the operator then sets `passphrase` by hand, and this command
/// finishes from there (state D).
pub fn policy_candidate(text: &str, original: &NodeConfig) -> Result<Option<String>, String> {
    let candidate = match original.wallet_encryption() {
        Some(WalletEncryption::Passphrase) => return Ok(None),
        Some(WalletEncryption::None) => replace_none_line(text)?,
        None => {
            let mut c = text.to_string();
            if !c.is_empty() && !c.ends_with('\n') {
                c.push('\n');
            }
            c.push_str("\n[wallet]\nencryption = \"passphrase\"\n");
            c
        }
    };
    let parsed = NodeConfig::from_toml(&candidate)
        .map_err(|e| format!("the edited node.toml would not parse ({e}); {MANUAL_EDIT}"))?;
    let mut expected = original.clone();
    expected.wallet = Some(WalletSettings {
        encryption: WalletEncryption::Passphrase,
        // THE OPERATOR'S SIGNING SETTING IS CARRIED, NOT RESET. This function
        // changes one thing -- the storage policy -- and the comparison below
        // is what proves it changed nothing else. Writing a default here
        // would make a node.toml that says `signing = "disabled"` fail to
        // migrate, or worse, migrate with the refusal quietly lifted.
        signing: original.wallet.as_ref().and_then(|w| w.signing),
        // AND THE BOUNDARY TABLE IS CARRIED FOR THE SAME REASON, UNCHANGED.
        // Resetting it to `None` here would let a migration silently remove an
        // operator's socket path and allow-list while reporting that it changed
        // only the storage policy -- and the comparison below would agree,
        // because it compares against whatever this literal says.
        boundary: original
            .wallet
            .as_ref()
            .and_then(|w| w.boundary.as_ref())
            .cloned(),
    });
    if parsed != expected {
        return Err(format!(
            "the edited node.toml would change more than the wallet policy; {MANUAL_EDIT}"
        ));
    }
    Ok(Some(candidate))
}

const MANUAL_EDIT: &str = "node.toml was not changed and nothing was written. Set \
`[wallet] encryption = \"passphrase\"` by hand and run `veltris-node wallet encrypt` again";

fn replace_none_line(text: &str) -> Result<String, String> {
    let mut in_wallet = false;
    let mut found: Option<usize> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let t = line.trim_start();
        if let Some(header) = t.strip_prefix('[') {
            in_wallet = !header.starts_with('[')
                && header.split_once(']').is_some_and(|(name, rest)| {
                    name.trim() == "wallet" && {
                        let r = rest.trim();
                        r.is_empty() || r.starts_with('#')
                    }
                });
            continue;
        }
        if !in_wallet {
            continue;
        }
        let Some(rest) = t.strip_prefix("encryption") else {
            continue;
        };
        if !rest.starts_with([' ', '\t', '=']) {
            continue;
        }
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let Some(tail) = value.strip_prefix("\"none\"") else {
            continue;
        };
        let tail = tail.trim();
        if !(tail.is_empty() || tail.starts_with('#')) {
            continue;
        }
        if found.is_some() {
            return Err(format!(
                "node.toml has more than one `encryption = \"none\"` in [wallet]; {MANUAL_EDIT}"
            ));
        }
        found = Some(start + (line.len() - value.len()));
    }
    let Some(at) = found else {
        return Err(format!(
            "node.toml's `[wallet] encryption = \"none\"` is not in the plain form this \
             command can change safely; {MANUAL_EDIT}"
        ));
    };
    let mut out = String::with_capacity(text.len() + 6);
    out.push_str(&text[..at]);
    out.push_str("\"passphrase\"");
    out.push_str(&text[at + "\"none\"".len()..]);
    Ok(out)
}

/// The owner the new files must have, or why the command may not run.
///
/// The wallet and `node.toml` must have one owner. Run as that owner, nothing
/// changes hands; run as root, every file this command writes is given that
/// owner and group, so the service can still read them. Anyone else is
/// refused before anything is written.
pub fn ownership(
    euid: Option<u32>,
    wallet: (u32, u32),
    config: (u32, u32),
) -> Result<Option<(u32, u32)>, String> {
    let Some(euid) = euid else {
        return Ok(None);
    };
    if wallet.0 != config.0 {
        return Err(format!(
            "wallet.vwlt (uid {}) and node.toml (uid {}) have different owners; fix the \
             ownership first",
            wallet.0, config.0
        ));
    }
    if euid == wallet.0 || euid == 0 {
        return Ok(Some(wallet));
    }
    Err(format!(
        "run this as the wallet's owner (uid {}), for example with `sudo -u <user>`: \
         files written as anyone else could not be used by the node",
        wallet.0
    ))
}

#[cfg(unix)]
pub(crate) fn effective_uid() -> Option<u32> {
    // SAFETY: a getter with no arguments.
    Some(unsafe { libc::geteuid() })
}

#[cfg(not(unix))]
pub(crate) fn effective_uid() -> Option<u32> {
    None
}

/// Why a plaintext backup must NOT be written to `backup`, or `None` if it may.
///
/// CHECKED BEFORE ANYTHING IS WRITTEN, which is the whole point. The only
/// destination check this command used to make was "it does not already
/// exist"; the directory was looked at by [`permissive_parent`] AFTER the
/// plaintext wallet had been written into it, and only as a notice, and only
/// on Unix. On Windows there was no destination check at all.
///
/// WHAT IT REFUSES, and the rule is deliberately narrow:
///
///   1. A parent that is not an existing directory. A typo is refused rather
///      than creating a directory tree nobody asked for.
///
///   2. A REPARSE POINT (symlink or junction) at the destination or at its
///      parent, on either platform. A link defeats every other check here:
///      the path says one thing and the bytes land somewhere else.
///
///   3. When the destination is OUTSIDE THE WALLET'S OWN DIRECTORY, a place
///      that PUBLISHES what is put in it: a UNC path, a folder shared with
///      every account on the machine, a recycle bin, or a consumer file-sync
///      root.
///
/// INSIDE the wallet's own directory nothing is refused, because the
/// plaintext wallet is ALREADY THERE: a copy beside it adds no exposure that
/// the wallet itself does not already have.
///
/// A TEMPORARY DIRECTORY IS A WARNING, NOT A REFUSAL — see
/// [`volatile_backup_destination`]. Its risk is durability, not disclosure,
/// and refusing it would refuse the disposable fixtures every test in this
/// crate uses, which is a change to what can be tested rather than to what is
/// safe.
///
/// WHAT IT IS NOT. This is a check on the NAME, not on the permissions. It
/// cannot tell a mapped network drive from a local one, or a world-readable
/// directory from a private one; both need the ACL FFI that launch-blocker 14
/// defers. A refusal here means "this is a known-bad place"; silence means
/// "this is not one of the places I can recognise", never "this is safe".
/// Refuse to put a PLAINTEXT WALLET in `wallet_path`'s own directory when that
/// directory admits other accounts or cannot be inspected.
///
/// WHY THIS REFUSES WHERE `unverifiable_or_permissive_parent` EXEMPTS, which
/// looks like a contradiction and is the opposite of one. The two callers are
/// asymmetric:
///
/// - `wallet encrypt` must not be refused on this ground. Refusing it leaves
///   the participant on a plaintext wallet, so the refusal would cause the
///   exposure it is trying to prevent. That is why the wallet's own directory
///   is exempt there, and why Cycle 13 makes the backup's destination private
///   instead of refusing.
/// - `wallet decrypt` CAN be refused on this ground, because refusing it
///   leaves the wallet ENCRYPTED -- the safer of the two states. There is
///   nothing to trade away, so this fails closed.
///
/// Codex Cycle 12 recorded that `decrypt` "installs a plaintext wallet through
/// the shared staging path" with no destination check of any kind: the one
/// command whose whole purpose is to write unencrypted keys to disk was the one
/// that never looked at where they were going.
///
/// The plaintext wallet's own access-control list still makes it unreadable by
/// the accounts the directory admits -- `create_private` sees to that. What a
/// permissive directory adds is the ability to DELETE or REPLACE it, which for
/// a file holding keys that cannot be re-derived is loss, and for a file an
/// operator may later load is substitution.
#[cfg(windows)]
pub(crate) fn unsafe_plaintext_destination(wallet_path: &Path) -> Option<String> {
    let dir = match wallet_path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let advice = "Decryption is refused rather than performed, which leaves your wallet \
                  ENCRYPTED -- the safer of the two outcomes, and the reason this is a \
                  refusal here and a notice in `wallet encrypt`. Move the data directory \
                  somewhere only you can read and run this again.";
    let user = match crate::win_private::current_user() {
        Ok(u) => u,
        Err(e) => {
            return Some(format!(
                "this account's own identity could not be read ({e}), so it cannot be \
                 established that {} is private to you. {advice}",
                dir.display()
            ));
        }
    };
    let o = match crate::win_private::observe_dir(&dir, &user) {
        Ok(o) => o,
        Err(e) => {
            return Some(format!(
                "the permissions on {} -- the directory your wallet lives in -- could not be \
                 read ({e}), so it has NOT been shown to be private to you. {advice}",
                dir.display()
            ));
        }
    };
    judge_plaintext_destination(&dir, &o)
}

/// THE SAME POLICY, ABOUT A DIRECTORY HANDLE THE CALLER ALREADY HOLDS.
///
/// WHY THIS EXISTS (Codex Cycle 13: *"`econ_node/decrypt.rs::decrypt` adds a
/// refusal for an unsafe location, but the check does not bind the subsequent
/// plaintext install to the checked destination"*).
///
/// `unsafe_plaintext_destination` opens the directory, judges it, and closes
/// it. The install then resolves the same path again -- so the directory that
/// was judged and the directory that receives a PLAINTEXT wallet are two
/// lookups, and in a mutable namespace they need not be the same object.
///
/// This judges the handle the install itself will use. `decrypt` now does
/// both: the path version before the acknowledgement, because an operator about
/// to type a passphrase is the only person who can still choose somewhere else,
/// and this one immediately before the bytes are installed, because that is
/// the check that is actually binding.
#[cfg(windows)]
pub(crate) fn unsafe_plaintext_destination_handle(
    dir_handle: &std::fs::File,
    shown: &Path,
) -> Option<String> {
    let advice = "Decryption is refused rather than performed, which leaves your wallet \
                  ENCRYPTED. Nothing was installed.";
    let user = match crate::win_private::current_user() {
        Ok(u) => u,
        Err(e) => {
            return Some(format!(
                "this account's own identity could not be read ({e}), so the directory the \
                 wallet was about to be written into cannot be shown to be private to you. \
                 {advice}"
            ));
        }
    };
    match crate::win_private::observe_dir_from_handle(dir_handle, &user) {
        Ok(o) => judge_plaintext_destination(shown, &o),
        Err(e) => Some(format!(
            "the permissions on the directory the wallet was about to be written into \
             could not be read from the handle holding it ({e}), so it has NOT been shown \
             to be private to you. {advice}"
        )),
    }
}

/// The policy itself, over facts someone else read.
///
/// SEPARATED SO THAT BOTH ENTRY POINTS DECIDE IDENTICALLY. Two copies of a
/// policy meant to be the same are a defect waiting for one of them to be
/// edited -- which is the same reason cycle 14 extracted
/// `win_private::with_owner_only_descriptor`.
#[cfg(windows)]
fn judge_plaintext_destination(dir: &Path, o: &crate::win_private::ObservedDir) -> Option<String> {
    let advice = "Decryption is refused rather than performed, which leaves your wallet \
                  ENCRYPTED -- the safer of the two outcomes, and the reason this is a \
                  refusal here and a notice in `wallet encrypt`. Move the data directory \
                  somewhere only you can read and run this again.";
    if o.reparse {
        return Some(format!(
            "{} is a junction or symbolic link, so the path your wallet is written through \
             says one thing and the bytes land somewhere else. {advice}",
            dir.display()
        ));
    }
    if o.unclassified_aces > 0 {
        return Some(format!(
            "{} of the access-control entries on {} are of a kind this check cannot \
             classify, and an entry that cannot be read cannot be shown to be harmless. \
             {advice}",
            o.unclassified_aces,
            dir.display()
        ));
    }
    // THE OWNER IS REQUIRED (cycle 15, Codex Cycle 14 Priority 1: "plaintext
    // destinations do not consistently require a verified owner and protected
    // DACL"). This check read three of the five facts `ObservedDir` carries
    // and not this one.
    //
    // An object's OWNER may rewrite its access-control list at any time,
    // whatever that list currently says. So every grant-based conclusion below
    // -- "no account other than you is granted anything" -- is a snapshot on a
    // directory somebody else owns, and they can change it between this check
    // and the write, with every check in between passing. A plaintext key is
    // the last thing that should be written into a directory on those terms.
    if !o.owner_is_caller {
        return Some(format!(
            "{} -- the directory your wallet lives in -- is owned by another account, \
             which may rewrite its permissions at any time no matter what they say now. \
             So it cannot be shown to stay private to you for as long as a PLAINTEXT \
             wallet sits in it. {advice}",
            dir.display()
        ));
    }
    // WHY `o.protected` IS NOT REQUIRED HERE, and this is a deliberate
    // difference from `send::ipc_dir_is_trustworthy`, which does require it.
    //
    // `SE_DACL_PROTECTED` means a directory does not inherit its parent's
    // entries. The IPC directory is one this program CREATES, so it can be
    // created protected and anything else is a defect. A data directory is the
    // OPERATOR'S, made with Explorer or `mkdir`, and a directory made that way
    // has inheritance enabled -- so requiring the bit here would refuse very
    // nearly every real installation, and a check that refuses the ordinary
    // case teaches an operator to work around it.
    // `mg613_an_ordinary_directory_is_not_protected_but_a_private_one_is`
    // measures that an ordinary directory is in fact unprotected, and has a
    // control showing the bit is readable at all, so this reasoning rests on a
    // measurement and not on a belief; if that test ever fails, this paragraph
    // is wrong and the bit should be required.
    //
    // What is lost is a FUTURE guarantee, and it is stated rather than
    // smuggled: the grant check below reads what the directory admits NOW. An
    // unprotected directory admits whatever its parent admits the next time
    // inheritance is propagated, and no check made at this moment can speak to
    // that.
    if !o.foreign_grants.is_empty() {
        return Some(format!(
            "{} -- the directory your wallet lives in -- grants access to {} other than you \
             ({}). A plaintext wallet there can be deleted or REPLACED by those accounts: \
             the file's own permissions keep them from reading it, and not from removing it \
             or putting another one in its place. {advice} (The local SYSTEM account and the \
             Administrators group are not counted: every directory in a Windows profile \
             grants them.)",
            dir.display(),
            if o.foreign_grants.len() == 1 {
                "an account".to_string()
            } else {
                format!("{} accounts", o.foreign_grants.len())
            },
            o.foreign_grants.join(", ")
        ));
    }
    None
}

#[cfg(unix)]
pub(crate) fn unsafe_plaintext_destination(wallet_path: &Path) -> Option<String> {
    permissive_parent(wallet_path).map(|w| {
        format!(
            "{w} Decryption is refused rather than performed, which leaves your wallet \
             ENCRYPTED -- the safer of the two outcomes."
        )
    })
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn unsafe_plaintext_destination(_wallet_path: &Path) -> Option<String> {
    None
}

pub(crate) fn unsafe_backup_destination(backup: &Path, wallet_path: &Path) -> Option<String> {
    let dir = match backup.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if !dir.is_dir() {
        return Some(format!(
            "{} is not an existing directory, so there is nowhere to write {}. \
             Create the directory first, or leave --plaintext-backup off and the \
             backup is written beside the wallet",
            dir.display(),
            backup.display()
        ));
    }
    // A link anywhere on the way makes the path a redirection rather than a
    // location. Checked on the destination itself too: it does not exist yet
    // (that was refused earlier), but a dangling symlink does.
    for p in [backup, dir.as_path()] {
        if is_reparse_point(p) {
            return Some(format!(
                "{} is a symbolic link or junction. A plaintext wallet is never written \
                 through a link: the path says one thing and the bytes land somewhere \
                 else. Name the real directory",
                p.display()
            ));
        }
    }
    // Inside the wallet's own directory, nothing below applies.
    let wallet_dir = wallet_path.parent().map(|p| p.to_path_buf());
    if let Some(w) = &wallet_dir
        && same_dir(&dir, w)
    {
        return None;
    }
    if let Some(reason) = published_location(&dir) {
        return Some(format!(
            "{} is {}. A PLAINTEXT wallet written there is a wallet you have given \
             away: anyone who can read that location can spend every coin in it. \
             Leave --plaintext-backup off and it is written beside the wallet, or \
             name a directory only you can read",
            dir.display(),
            reason
        ));
    }
    None
}

/// Whether `path` carries a reparse point: a symlink on Unix, a symlink or a
/// junction on Windows. Junctions are why the raw attribute is read rather
/// than `FileType::is_symlink`, which does not report every reparse tag.
#[cfg(windows)]
fn is_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    /// `FILE_ATTRIBUTE_REPARSE_POINT`.
    const REPARSE: u32 = 0x0000_0400;
    std::fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & REPARSE != 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn is_reparse_point(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Two directories that name the same place, as far as the filesystem will
/// say. Canonicalised, so `.`, `..` and a different spelling of the same
/// directory do not read as different places; both exist by the time this is
/// called.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// `dir` as one lower-case string with `\` separators and a trailing one, so
/// a needle like `\users\public\` matches the directory itself as well as
/// anything under it, and does not match `\users\publicuser\`.
fn matchable(dir: &Path) -> String {
    let canonical = std::fs::canonicalize(dir)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
        .to_lowercase()
        .replace('/', "\\");
    let s = if canonical.is_empty() {
        dir.to_string_lossy().to_lowercase().replace('/', "\\")
    } else {
        canonical
    };
    if s.ends_with('\\') {
        s
    } else {
        format!("{s}\\")
    }
}

/// Whether `dir` is a place that PUBLISHES what is put in it, and why.
/// Name-based, by design: see [`unsafe_backup_destination`].
fn published_location(dir: &Path) -> Option<&'static str> {
    // A UNC path leaves the machine. Checked on the SPELLING, before
    // canonicalisation turns a local path into a `\\?\` verbatim one.
    let shown = dir.to_string_lossy();
    if shown.starts_with("\\\\") && !shown.starts_with("\\\\?\\") {
        return Some("a network path, so the backup leaves this machine");
    }
    let lower = matchable(dir);
    for (needle, why) in [
        ("\\$recycle.bin\\", "a recycle bin"),
        (
            "\\users\\public\\",
            "a folder shared with every account on this machine",
        ),
        (
            "\\programdata\\",
            "a folder shared with every account on this machine",
        ),
        (
            "\\onedrive",
            "a cloud-synchronised folder, so the backup is uploaded",
        ),
        (
            "\\dropbox\\",
            "a cloud-synchronised folder, so the backup is uploaded",
        ),
        (
            "\\google drive\\",
            "a cloud-synchronised folder, so the backup is uploaded",
        ),
        (
            "\\googledrive\\",
            "a cloud-synchronised folder, so the backup is uploaded",
        ),
        (
            "\\iclouddrive\\",
            "a cloud-synchronised folder, so the backup is uploaded",
        ),
        (
            "\\icloud drive\\",
            "a cloud-synchronised folder, so the backup is uploaded",
        ),
    ] {
        if lower.contains(needle) {
            return Some(why);
        }
    }
    None
}

/// A warning when the backup's directory is one the system may empty.
///
/// NOT A REFUSAL. The risk is that the only plaintext copy of a wallet
/// disappears, which is a durability problem and the operator's to weigh —
/// unlike disclosure, which [`unsafe_backup_destination`] refuses outright.
/// `$TEMP` is consulted rather than guessed at, because it is where the
/// operating system itself puts things it may delete.
pub(crate) fn volatile_backup_destination(backup: &Path) -> Option<String> {
    let dir = match backup.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let lower = matchable(&dir);
    let mut hit = lower.contains("\\windows\\temp\\");
    for var in ["TEMP", "TMP", "TMPDIR"] {
        if hit {
            break;
        }
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            let t = matchable(Path::new(&v));
            if t.len() > 1 && lower.starts_with(&t) {
                hit = true;
            }
        }
    }
    // THE DEFAULT TEMPORARY DIRECTORY COUNTS EVEN WHEN NO VARIABLE NAMES IT
    // (first hosted Linux run, 2026-12-20). The three variables above are how
    // Windows says where the temporary directory is, and on Windows one of them
    // is always set. A stock Linux host sets NONE of them: `TMPDIR` is unset and
    // the temporary directory is `/tmp` by convention, which is what
    // `std::env::temp_dir()` returns in that case. So on Linux a plaintext
    // backup written into `/tmp` drew no volatility warning at all -- the
    // operator was not told that the only manual recovery path for their wallet
    // was sitting somewhere the system empties. The warning was not wrong on
    // Windows; it was absent on Linux.
    //
    // This asks the platform instead of guessing, so it needs no per-platform
    // list and stays correct if `TMPDIR` IS set (it returns that). Still not
    // covered: `/var/tmp`, which is also periodically cleaned but which
    // `temp_dir()` never names -- recorded rather than silently widened.
    if !hit {
        let t = matchable(&std::env::temp_dir());
        if t.len() > 1 && lower.starts_with(&t) {
            hit = true;
        }
    }
    hit.then(|| {
        format!(
            "warning: {} is a temporary directory, which the system may empty without \
             asking. A plaintext backup is the manual recovery path for this wallet: if \
             it is deleted, nothing restores from it. Move it somewhere you keep.",
            dir.display()
        )
    })
}

/// A warning when the backup's directory grants any group or other access.
#[cfg(unix)]
pub(crate) fn permissive_parent(path: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let mode = std::fs::metadata(dir).ok()?.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then(|| {
        format!(
            "warning: the backup's directory {} is mode {mode:o}, which grants group or \
             other access. The backup itself is 0600.",
            dir.display()
        )
    })
}

/// Windows has no mode bits, so there is no notice to give here; the
/// directory's access-control list is a REFUSAL instead — see
/// [`unverifiable_or_permissive_parent`], which is called from the refusal
/// chain in [`encrypt`] before a passphrase is read.
#[cfg(not(unix))]
pub(crate) fn permissive_parent(_path: &Path) -> Option<String> {
    None
}

/// Why the directory `backup` goes into must not receive a plaintext wallet,
/// or `None` when it was inspected and is private to this account.
///
/// ADDED 2026-12-02 (Codex finding B4). On Windows the parent directory was
/// never inspected at all: [`permissive_parent`] was `#[cfg(unix)]` with a
/// `None` stub for every other platform, so the one place that could have
/// noticed a world-readable destination did nothing on the platform this
/// client ships for. `unsafe_backup_destination` refuses a destination by
/// NAME, which catches the mistakes people make and cannot see a permission;
/// its own documentation says so and defers the ACL check to "launch-blocker
/// 14". This is that check.
///
/// IT REFUSES RATHER THAN WARNING, and it refuses when it CANNOT TELL. A
/// directory whose access-control list could not be read has not been shown
/// to be private, and a plaintext wallet is the one file where "I could not
/// establish this" and "this is fine" must not produce the same outcome. That
/// is the same rule `win_private::require_owner_only` follows for the file
/// itself.
///
/// UNIX IS DELIBERATELY UNCHANGED. There the directory's mode is already
/// inspected and reported through [`permissive_parent`] as a notice, and a
/// group-readable directory (`0750`) is a normal, intentional arrangement on
/// a multi-user Unix host. Turning that notice into a refusal would change
/// behaviour on a platform where the defect does not exist, which is wider
/// than the finding.
#[cfg(windows)]
pub(crate) fn unverifiable_or_permissive_parent(
    backup: &Path,
    wallet_path: &Path,
) -> Option<String> {
    let dir = match backup.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    // INSIDE THE WALLET'S OWN DIRECTORY NOTHING IS REFUSED, exactly as
    // `unsafe_backup_destination` does not refuse it, and for the same reason:
    // THE PLAINTEXT WALLET IS ALREADY THERE. A copy beside it adds no exposure
    // the wallet does not already have.
    //
    // THIS EXEMPTION IS NOT A CONVENIENCE, IT IS A CORRECTION. The first
    // version of this function had no such carve-out, and the default backup
    // destination IS the wallet's own directory. So for a participant whose
    // data directory is permissive — `C:\tmp` on this host is one, which is
    // why the participant instructions name it — `wallet encrypt` would have
    // been refused outright. That refusal would have blocked the one operation
    // that ENCRYPTS their wallet and left them on a plaintext one: strictly
    // worse than the exposure it was trying to prevent, caused by a check
    // meant to help. Found by re-reading this against
    // `unsafe_backup_destination` before the authoritative run, not by a test.
    //
    // The exposure is real and is still reported — as a NOTICE, below in
    // `encrypt`, which is the honest shape: it is the wallet's directory that
    // is wrong, and moving the data directory is a bigger decision than this
    // command.
    if let Some(w) = wallet_path.parent()
        && same_dir(&dir, w)
    {
        return None;
    }
    let user = match crate::win_private::current_user() {
        Ok(u) => u,
        Err(e) => {
            return Some(format!(
                "this account's own identity could not be read ({e}), so it cannot be \
                 established that {} is private to you. A plaintext wallet is not written to \
                 a directory whose permissions could not be checked",
                dir.display()
            ));
        }
    };
    let o = match crate::win_private::observe_dir(&dir, &user) {
        Ok(o) => o,
        Err(e) => {
            return Some(format!(
                "the permissions on {} could not be read ({e}), so it has NOT been shown to \
                 be private to you. A plaintext wallet is the only copy of keys that cannot \
                 be re-derived, so a directory that cannot be checked is refused rather than \
                 assumed safe. Name a directory in your own profile, or leave \
                 --plaintext-backup off and the backup is written beside the wallet",
                dir.display()
            ));
        }
    };
    judge_backup_destination(&dir, &o)
}

/// THE BACKUP-DESTINATION POLICY ITSELF, over facts someone else read.
///
/// SEPARATED IN CYCLE 17 so that the pathname entry point above and the
/// handle-bound one below decide IDENTICALLY -- the same reason cycle 15
/// extracted [`judge_plaintext_destination`], and the same reason cycle 14
/// extracted `win_private::with_owner_only_descriptor`. Two copies of one
/// policy are a defect waiting for one of them to be edited, and this cycle's
/// whole subject is a check and an operation that had drifted apart.
#[cfg(windows)]
fn judge_backup_destination(dir: &Path, o: &crate::win_private::ObservedDir) -> Option<String> {
    // The same fact `unsafe_backup_destination` checks by path attribute, read
    // here from the handle whose permissions were just read — so it is about
    // one object rather than two lookups.
    if o.reparse {
        return Some(format!(
            "{} is a junction or symbolic link. A plaintext wallet is never written through \
             a link: the path says one thing and the bytes land somewhere else. Name the \
             real directory",
            dir.display()
        ));
    }
    if o.unclassified_aces > 0 {
        return Some(format!(
            "{} of the access-control entries on {} are of a kind this check cannot \
             classify, and an entry that cannot be read cannot be shown to be harmless. A \
             plaintext wallet is refused rather than written into a directory whose \
             permissions are not established",
            o.unclassified_aces,
            dir.display()
        ));
    }
    if !o.foreign_grants.is_empty() {
        return Some(format!(
            "{} grants access to {} other than you ({}). A PLAINTEXT wallet written there is \
             a wallet you have given away: anyone who can read that directory can spend \
             every coin in it. Leave --plaintext-backup off and it is written beside the \
             wallet, or name a directory only you can read. (The local SYSTEM account and \
             the Administrators group are not counted here: every directory in a Windows \
             profile grants them, and an account in either can already read anything on \
             this machine.)",
            dir.display(),
            if o.foreign_grants.len() == 1 {
                "an account".to_string()
            } else {
                format!("{} accounts", o.foreign_grants.len())
            },
            o.foreign_grants.join(", ")
        ));
    }
    None
}

/// THE SAME POLICY, ABOUT THE DIRECTORY HANDLE THE BACKUP WILL BE CREATED IN.
///
/// WHY THIS EXISTS (cycle 17, Codex Cycle 16, verbatim): *"`AsNamed` and
/// `decrypt.rs::write_backup` still resolve the destination separately from
/// the earlier policy check... Bind the remaining destination checks to the
/// handle used for creation."*
///
/// Cycle 16 bound CREATE, WRITE, READBACK and CLEANUP to one handle and said
/// plainly that CHECK -> CREATE was still two lookups for an operator-named
/// destination. This closes that: the handle is opened once by
/// [`open_destination_dir`], judged here, and then used. Nothing between the
/// judgement and the write resolves a name.
///
/// IT ALSO BINDS THE PART OF THE POLICY THAT IS ABOUT A NAME. Some of the
/// refusal is irreducibly nominal -- [`published_location`] refuses
/// `\Users\Public`, a UNC share, a removable volume -- and a name cannot be
/// read off an access-control list. That half used to be applied to the
/// string the operator typed, which says nothing about where a handle opened
/// from it leads. It is now applied to
/// [`crate::win_private::final_path_of`]'s answer: the canonical path the
/// KERNEL gives for the object being held, with every reparse point already
/// followed. A junction into `C:\Users\Public` is refused by the same rule
/// that refuses typing it.
///
/// WHICH DESTINATIONS ARE ALLOWED IS UNCHANGED, except where the typed path
/// and the real object disagree -- and where they disagree, the old answer
/// was about the wrong object. Codex's requirement 9 is that encryption keeps
/// working for legacy installations, so the wallet's own directory is exempt
/// here exactly as it is in the pathname version, and for the same reason:
/// the plaintext wallet is already there.
#[cfg(windows)]
pub(crate) fn backup_destination_refused_from_handle(
    dir_handle: &std::fs::File,
    shown: &Path,
    wallet_path: &Path,
) -> Option<String> {
    // WHERE THE HANDLE ACTUALLY LEADS. A failure here is a refusal: a
    // destination whose location could not be established has not been shown
    // to be an acceptable one, and a plaintext key is the last file to write
    // on the strength of "probably where I asked for".
    let real = match crate::win_private::final_path_of(dir_handle) {
        Ok(p) => p,
        Err(e) => {
            return Some(format!(
                "the directory holding {} could not be identified from the handle opened on \
                 it ({e}), so it has NOT been shown to be an acceptable place for a \
                 PLAINTEXT wallet. Nothing was written",
                shown.display()
            ));
        }
    };
    // THE WALLET'S OWN DIRECTORY IS EXEMPT, compared as objects rather than as
    // spellings: `final_path_of` and `canonicalize` both return the `\\?\C:\`
    // form on this platform.
    if let Some(w) = wallet_path.parent()
        && let Ok(wreal) = std::fs::canonicalize(w)
        && wreal == real
    {
        return None;
    }
    if let Some(reason) = published_location(&real) {
        let where_it_leads = if real == shown {
            String::new()
        } else {
            format!(
                " The path you named, {}, leads there: it is not where the name suggests.",
                shown.display()
            )
        };
        return Some(format!(
            "{} is {}.{where_it_leads} A PLAINTEXT wallet written there is a wallet you \
             have given away: anyone who can read that location can spend every coin in \
             it. Leave --plaintext-backup off and it is written beside the wallet, or \
             name a directory only you can read",
            real.display(),
            reason
        ));
    }
    let user = match crate::win_private::current_user() {
        Ok(u) => u,
        Err(e) => {
            return Some(format!(
                "this account's own identity could not be read ({e}), so it cannot be \
                 established that {} is private to you. A plaintext wallet is not written \
                 to a directory whose permissions could not be checked",
                real.display()
            ));
        }
    };
    match crate::win_private::observe_dir_from_handle(dir_handle, &user) {
        Ok(o) => judge_backup_destination(&real, &o),
        Err(e) => Some(format!(
            "the permissions on {} could not be read from the handle holding it ({e}), so \
             it has NOT been shown to be private to you. A plaintext wallet is the only \
             copy of keys that cannot be re-derived, so a directory that cannot be checked \
             is refused rather than assumed safe",
            real.display()
        )),
    }
}

/// Unix: the directory's mode is already reported by [`permissive_parent`] as
/// a notice, and that behaviour is unchanged — see the Windows version for
/// why.
#[cfg(not(windows))]
pub(crate) fn unverifiable_or_permissive_parent(
    _backup: &Path,
    _wallet_path: &Path,
) -> Option<String> {
    None
}

/// A NOTICE when the wallet's own directory admits another account.
///
/// The companion to the exemption in [`unverifiable_or_permissive_parent`]:
/// that function does not refuse a backup written beside the wallet, because
/// the wallet is already there. But "already exposed" is not "fine", and an
/// operator who is about to type an acknowledgement phrase is the one person
/// who can act on it. So it is said, once, before the acknowledgement — and
/// it names the WALLET's directory rather than the backup's, because that is
/// what is wrong.
#[cfg(windows)]
pub(crate) fn wallet_directory_is_permissive(wallet_path: &Path) -> Option<String> {
    let dir = match wallet_path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let user = crate::win_private::current_user().ok()?;
    let o = crate::win_private::observe_dir(&dir, &user).ok()?;
    if o.foreign_grants.is_empty() {
        return None;
    }
    Some(format!(
        "warning: {} — the directory holding your WALLET — grants access to {} other than \
         you ({}). The plaintext backup is written there, so it is no more exposed than the \
         wallet already is, and that is the point: this is not about the backup. Anyone who \
         can read that directory can already read the wallet. Move the data directory \
         somewhere only you can read, and run this again.",
        dir.display(),
        if o.foreign_grants.len() == 1 {
            "an account".to_string()
        } else {
            format!("{} accounts", o.foreign_grants.len())
        },
        o.foreign_grants.join(", ")
    ))
}

#[cfg(not(windows))]
pub(crate) fn wallet_directory_is_permissive(_wallet_path: &Path) -> Option<String> {
    None
}

/// The current UTC time as `yyyymmddThhmmssZ`.
pub(crate) fn utc_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d) = crate::logging::civil_from_days((secs / 86_400) as i64);
    let tod = secs % 86_400;
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
mod tests;
