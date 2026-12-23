//! Atomic file replacement, shared by the wallet store and `node.toml`.
//!
//! One discipline (H-6, docs/wallet/Wallet-Encryption-Design.md §11): a
//! temporary file next to the target, created exclusively and private, written
//! in full and `fsync`ed, and only then renamed into place. A crash before the
//! rename leaves the target as it was; after it, the target is complete.
//!
//! The steps are separate so a caller can verify what it staged before it
//! commits it, and decide its own policy for the parent-directory `fsync` and
//! for a temp left by a failure. Nothing here deletes a file this process did
//! not create, and nothing writes through a symlink.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

/// `<path>.tmp`, the one temporary name for `path`.
pub(crate) fn temp_path(path: &Path) -> PathBuf {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    PathBuf::from(tmp)
}

/// Bytes written to a private temporary file next to their destination,
/// `fsync`ed, and not yet in place.
///
/// Dropping it leaves the temp where it is (the wallet store's long-standing
/// behaviour: a temp left by a failure is private, and the next save unlinks
/// it). [`Staged::abandon`] removes it.
pub(crate) struct Staged {
    file: File,
    tmp: PathBuf,
    path: PathBuf,
    /// Which filesystem object [`stage`] created, captured from the handle.
    ///
    /// EVERY OPERATION THAT USES `tmp` AS A NAME CHECKS THIS FIRST. See
    /// [`Staged::same_object`].
    // COMPILED ONLY WHERE IT IS READ (cycle 18). The Windows install no
    // longer compares identities by name -- see `still_at_its_staged_name` --
    // so on a Windows NON-TEST build this field and the two methods below do
    // not exist at all, which is why that build still reports zero never-used
    // warnings. The tests keep them, and so does every other platform.
    #[cfg(not(windows))]
    id: FileId,
    /// The mode last set, for the exclusive-create install path.
    mode: std::cell::Cell<Option<u32>>,
    /// A handle on the directory the destination lives in, opened by [`stage`]
    /// and used as the root a handle-bound rename resolves against.
    ///
    /// `Some` on Windows, `None` elsewhere -- see [`open_root`]. The whole
    /// point of holding it is that it was opened ONCE: whatever the
    /// destination's parent path resolved to then is where the file is
    /// installed, so nothing that happens to the namespace afterwards can
    /// redirect the install.
    root: Option<File>,
    /// The destination's final component, and the temporary file's.
    ///
    /// ADDED 2026-12-02 cycle 14. With `root` held, an install is (directory
    /// handle, leaf name) and nothing else -- so the leaf has to be kept
    /// alongside the handle. Deriving it from `path` at install time would
    /// work and would also mean the install reads `path` again, which is the
    /// habit this cycle is removing.
    leaf: std::ffi::OsString,
    tmp_leaf: std::ffi::OsString,
    /// Whether the temporary was created DELETE-ON-CLOSE, so that a process
    /// that dies between [`stage_volatile`] and the commit leaves no file
    /// holding key material behind.
    ///
    /// See [`stage_volatile`] for what this does and does not promise, and
    /// [`Staged::settle`] for why it has to be cleared before the install.
    volatile: std::cell::Cell<bool>,
}

/// Which filesystem object a handle refers to.
///
/// WHY THERE IS A TYPE FOR THIS (Codex finding B3, corrected 2026-12-02).
/// This module separates staging from committing on purpose, so a caller can
/// check what it staged before putting it in place — the wallet store does
/// exactly that. But the check read the bytes through the HANDLE
/// ([`Staged::read_back`]) and the install moved the file by its NAME
/// (`std::fs::rename`), so the object verified and the object installed were
/// identified two different ways. The temp is created with `FILE_SHARE_DELETE`
/// (deliberately — see `win_private::create_private`), so in a directory that
/// grants another account delete-child rights it can be unlinked and a
/// different file created at `<path>.tmp` in between. The rename would then
/// install that file as the wallet, and nothing would have noticed.
///
/// The residual window is stated plainly rather than papered over: comparing
/// the identity immediately before the rename narrows the gap to the interval
/// between that comparison and the rename syscall, and no name-based API can
/// close it entirely. What it does remove is the SILENT case — a substitution
/// is now a refusal that names the file, not an unremarked success. Renaming
/// by handle (`SetFileInformationByHandle` with `FileRenameInfo`) would close
/// it on Windows and was considered; it needs `DELETE` access on the staging
/// handle, a new `windows-sys` feature and variable-length structure
/// marshalling, and it has no Unix counterpart, so it is a larger change than
/// the defect warrants and is recorded as the next step rather than taken now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(any(unix, windows)), allow(dead_code))]
pub(crate) struct FileId {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    inner: crate::win_private::FileId,
}

/// The identity of the object `file` refers to.
#[cfg(unix)]
fn identity(file: &File) -> std::io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok(FileId {
        dev: m.dev(),
        ino: m.ino(),
    })
}

/// The identity of whatever is at `path` now, never following a symlink.
#[cfg(unix)]
fn identity_of_path(path: &Path) -> std::io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path)?;
    Ok(FileId {
        dev: m.dev(),
        ino: m.ino(),
    })
}

/// WINDOWS NO LONGER CALLS THIS EITHER, as of cycle 18, and it is kept for
/// the same reason as [`identity_of_path`] below.
///
/// `stage_inner` used to record a staged file's identity here and compare it
/// at install time. The Windows install now asks the staging handle where it
/// is (`Staged::still_at_its_staged_name`), which needs nothing recorded
/// earlier -- and, unlike the old check, works while the delete-on-close mark
/// is still set, which is what closed the interval this cycle was asked to
/// close. Deleting one arm of a platform split would leave a function that
/// compiles on two platforms and not the third, so it is marked rather than
/// removed: the next reader should know it is unused ON PURPOSE.
#[cfg(windows)]
#[allow(dead_code)]
fn identity(file: &File) -> std::io::Result<FileId> {
    Ok(FileId {
        inner: crate::win_private::identity(file)?,
    })
}

/// WINDOWS NO LONGER CALLS THIS, and it is kept rather than deleted.
///
/// `Staged::identity_of_temp` asks the directory handle instead (cycle 14), so
/// the install depends on no path component at all. This variant remains
/// because it is the Windows arm of a three-way `cfg` whose other arms are
/// live, and deleting one arm of a platform split leaves a function that
/// compiles on two platforms and not the third. It is marked rather than
/// silently warned about, so that the next reader knows it is unused ON
/// PURPOSE and not by oversight.
#[cfg(windows)]
#[allow(dead_code)]
fn identity_of_path(path: &Path) -> std::io::Result<FileId> {
    Ok(FileId {
        inner: crate::win_private::identity_of_path(path)?,
    })
}

/// Neither Unix nor Windows: no mechanism, and nothing is claimed. The
/// identity compares equal to itself and to nothing else, so the checks below
/// neither pass falsely nor refuse every write on a platform this client is
/// not built for.
#[cfg(not(any(unix, windows)))]
fn identity(_file: &File) -> std::io::Result<FileId> {
    Ok(FileId {})
}

#[cfg(not(any(unix, windows)))]
fn identity_of_path(_path: &Path) -> std::io::Result<FileId> {
    Ok(FileId {})
}

/// Write `bytes` to `<path>.tmp`: a stale temp is unlinked first (the name
/// itself — for a symlink, the link, never its target); the new one is
/// created exclusively at mode 0600, so whatever appears at that name in
/// between is refused rather than followed or truncated; then written in full
/// and `fsync`ed.
/// A handle on the directory `path` will be installed into.
///
/// Windows only. There is no Unix counterpart here because this module's Unix
/// install is already a single `rename` within one directory and the identity
/// check in front of it is this platform's whole remedy; `renameat` with a
/// directory file descriptor would be the equivalent and is left for the day
/// this code has a Unix participant to protect.
#[cfg(windows)]
fn open_root(path: &Path) -> std::io::Result<Option<File>> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    // CYCLE 15: `win_nt::open_dir`, NOT `win_private::open_dir_for_rename`.
    //
    // This handle is the `RootDirectory` of every handle-relative step of the
    // install -- `win_nt::open_in` for the identity read-back,
    // `win_private::create_private_in` for the temporary file, and
    // `win_nt::rename_in` for the install itself. Until now it was opened by
    // cycle 13's lease function, which predates all three and asks for a
    // different access mask. `win_nt::open_dir` is the opener that module
    // defines for its own root directories, its mask is now the union of both,
    // and it keeps the lease property that mattered: the share mode still omits
    // `FILE_SHARE_DELETE`, so the directory cannot be renamed or removed while
    // a file is staged into it. See `win_nt::open_dir` for what was MEASURED
    // and what is therefore not claimed.
    crate::win_nt::open_dir(&dir).map(Some).map_err(|e| {
        std::io::Error::new(
            e.kind(),
            format!(
                "{} could not be opened as a directory, so the file staged for {} could not \
                 be bound to the place it is meant to go: {e}",
                dir.display(),
                path.display()
            ),
        )
    })
}

#[cfg(not(windows))]
fn open_root(_path: &Path) -> std::io::Result<Option<File>> {
    Ok(None)
}

pub(crate) fn stage(path: &Path, bytes: &[u8]) -> std::io::Result<Staged> {
    stage_inner(path, bytes, false)
}

/// As [`stage`], and on Windows THE TEMPORARY CANNOT OUTLIVE THIS PROCESS.
///
/// WHY THIS EXISTS (cycle 17, Codex Cycle 16: "`fs_atomic.rs::commit_keeping_handle`
/// now attempts handle-based cleanup on flush failure, but a crash can leave a
/// protected temporary containing plaintext").
///
/// Every cleanup path in this module is CODE, and code does not run after the
/// process is gone. `abandon`, `remove_our_temp` and the sweep in
/// `commit_keeping_handle` all close the windows where this process keeps
/// running; none of them closes the window where it stops. What closes that
/// one is making the KERNEL the party responsible for the removal: the
/// temporary is created and then immediately marked delete-on-close, so the
/// file is unlinked when its last handle closes -- and the last handle closes
/// when the process exits, however it exits. A panic, an unwind that skips the
/// cleanup, `TerminateProcess`, an `abort`: all of them take the temporary
/// with them.
///
/// WHAT THIS DOES NOT PROMISE, said plainly because the finding is about
/// durability. The delete disposition lives in the file object the kernel
/// holds, not in the on-disk metadata, so it is NOT a guarantee across an
/// unclean shutdown. If the machine loses power or bugchecks with a file
/// staged, the temporary can survive, exactly as before. This narrows the
/// window from "the process stopped" to "the machine stopped"; it does not
/// remove it, and nothing here should be read as saying a staged plaintext
/// file can never be found on disk.
///
/// NOR IS IT A PROPERTY OF EVERY PLATFORM. Off Windows there is no
/// delete-on-close and this is exactly [`stage`]; [`Staged::is_volatile`] is
/// then `false`, which is the way to ask rather than to assume.
///
/// THE NAME IS NOT OPENABLE WHILE THE MARK IS SET -- measured, W134. It is a
/// second property this did not set out to buy: while the mark is set, no
/// other process can open that name at all.
///
/// CYCLE 18 CHANGED WHAT THAT COSTS. Until this cycle the identity check
/// resolved `tmp_leaf` inside the directory handle, which a delete-pending
/// name refuses -- so [`Staged::settle`] had to clear the mark BEFORE the
/// check, and the staged plaintext was openable by name for the whole
/// interval between them. The check now asks the STAGING HANDLE where it is
/// (`still_at_its_staged_name`, over `GetFinalPathNameByHandleW`), which W139
/// measures as answering on a delete-pending handle. It therefore runs while
/// the mark is still set, and that interval is gone.
pub(crate) fn stage_volatile(path: &Path, bytes: &[u8]) -> std::io::Result<Staged> {
    stage_inner(path, bytes, true)
}

fn stage_inner(path: &Path, bytes: &[u8], volatile: bool) -> std::io::Result<Staged> {
    let tmp = temp_path(path);
    let leaf = leaf_of(path)?;
    let tmp_leaf = leaf_of(&tmp)?;
    // THE DESTINATION'S DIRECTORY, AS AN OBJECT, FIRST -- BEFORE THE TEMPORARY
    // FILE EXISTS.
    //
    // THE ORDER CHANGED IN CYCLE 14 AND THE ORDER IS THE POINT. Until now the
    // temporary file was created by PATH and the directory handle was opened
    // afterwards, so the one thing the handle was supposed to make stable --
    // where this file lives -- was decided before the handle existed. Opening
    // the directory first means every later step is (this handle, a leaf), and
    // no ancestor of `path` is consulted again.
    let root = open_root(path)?;
    let mut file = create_temp_in(root.as_ref(), &tmp, &tmp_leaf)?;
    // Off Windows the identity is recorded here and compared at install time.
    // On Windows there is nothing to record: the staging handle is asked where
    // it is instead, which needs no earlier reading.
    #[cfg(not(windows))]
    let id = identity(&file)?;
    let staged = Staged {
        file: file.try_clone()?,
        tmp,
        path: path.to_path_buf(),
        #[cfg(not(windows))]
        id,
        mode: std::cell::Cell::new(None),
        root,
        leaf,
        tmp_leaf,
        volatile: std::cell::Cell::new(false),
    };
    set_private(&file)?;
    // THE MARK GOES ON BEFORE THE BYTES DO. `set_private` first, because an
    // owner-only DACL is what makes the file private while it exists; the
    // delete-on-close mark second, because from here on the file is going to
    // hold the caller's bytes and this is the last moment before it does. The
    // order means there is no instant at which the staged content is on disk
    // without BOTH protections.
    if volatile && cannot_outlive_process(&file)? {
        staged.volatile.set(true);
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(staged)
}

/// Mark `f` delete-on-close, and say whether it is marked. Windows only; see
/// [`stage_volatile`].
///
/// A FAILURE IS AN ERROR, NOT A DOWNGRADE. On the platform that has this, a
/// caller asked for it because the bytes are key material, and staging them
/// without it while reporting success is the shape of defect this cycle keeps
/// finding -- a check that returns `Ok` on every failure (cycle 12) or a
/// readback that confirms the wrong fact (cycle 12 again).
#[cfg(windows)]
pub(crate) fn cannot_outlive_process(f: &File) -> std::io::Result<bool> {
    crate::win_private::delete_by_handle(f)
        .map(|()| true)
        .map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!(
                    "the staged file could not be marked so that it cannot outlive this \
                 process, and it is not staged at all rather than staged without that: {e}"
                ),
            )
        })
}

/// Elsewhere there is no delete-on-close, and this reports `false` so that the
/// `Staged` SAYS SO rather than claiming a property it does not have. See
/// [`Staged::is_volatile`], which the tests assert per platform: on Windows it
/// must be true after `stage_volatile`, and here it must be false. The one
/// portable equivalent (`O_TMPFILE` plus `linkat`) cannot be reached through
/// `std` and does not exist on macOS; Unix is not a participant platform for
/// this client, and the finding this answers is a Windows finding.
#[cfg(not(windows))]
pub(crate) fn cannot_outlive_process(_f: &File) -> std::io::Result<bool> {
    Ok(false)
}

/// Clear what [`cannot_outlive_process`] set, so `f`'s object SURVIVES the
/// closing of its last handle.
///
/// For a file created at its final name rather than staged -- the wallet
/// backups, which `write_backup` creates directly in the destination because a
/// backup has no object to replace. Those are marked at creation and cleared
/// here once the bytes are written, read back and decoded, so an interruption
/// at any point before that leaves NO backup file rather than a partial one
/// wearing the name of a recovery copy.
///
/// [`Staged::settle`] is the staged form of the same step.
#[cfg(windows)]
pub(crate) fn may_outlive_process(f: &File) -> std::io::Result<()> {
    crate::win_private::keep_by_handle(f)
}

/// Nothing was marked off Windows, so there is nothing to clear. This is not a
/// downgrade: [`cannot_outlive_process`] reported `false` there and said so.
#[cfg(not(windows))]
pub(crate) fn may_outlive_process(_f: &File) -> std::io::Result<()> {
    Ok(())
}

/// Create the no-replace destination, inside the held directory where there is
/// one.
///
/// `create_private_in` keeps `FILE_CREATE`, so this still refuses an existing
/// name -- a file, a directory, a link, anything -- which is the guarantee
/// `commit_no_replace` is named for.
#[cfg(windows)]
fn create_destination(
    root: Option<&File>,
    path: &Path,
    leaf: &std::ffi::OsStr,
) -> std::io::Result<File> {
    match root {
        Some(dir) => crate::win_private::create_private_in(dir, leaf),
        None => create_private(path),
    }
}

#[cfg(not(windows))]
fn create_destination(
    _root: Option<&File>,
    path: &Path,
    _leaf: &std::ffi::OsStr,
) -> std::io::Result<File> {
    create_private(path)
}

/// Remove the object `f` refers to, through `f`.
#[cfg(windows)]
fn remove_created(f: &File, _path: &Path) -> std::io::Result<()> {
    crate::win_nt::delete_by_handle(f)
}

/// Elsewhere, by name -- which is what it was, and is not a regression: std
/// has no handle-bound unlink, and Unix is not a participant platform for this
/// client. Keeping the removal matters more than how it is addressed, because
/// without it a failed write leaves a partial file at the destination.
#[cfg(not(windows))]
fn remove_created(_f: &File, path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

/// A path's final component, or an error naming why there is none.
fn leaf_of(path: &Path) -> std::io::Result<std::ffi::OsString> {
    match path.file_name() {
        Some(n) if !n.is_empty() => Ok(n.to_os_string()),
        _ => Err(std::io::Error::other(format!(
            "{} has no final component, so there is no file to stage",
            path.display()
        ))),
    }
}

/// Create the temporary file, exclusively, inside the directory `root` refers
/// to.
///
/// A PRE-EXISTING TEMPORARY IS NO LONGER DELETED BY NAME, which was Codex's
/// cycle-13 finding. `stage` used to begin
///
/// ```text
///     let _ = std::fs::remove_file(&tmp);
/// ```
///
/// and that line did three wrong things at once: it resolved a path, it
/// deleted whatever that path found -- a file this process does not own, or a
/// link pointing somewhere else entirely -- and it discarded the result, so
/// nothing was learned either way. The only reason it was there was to make
/// the exclusive create below succeed after a crash had left a stale temp.
///
/// So the exclusive create comes FIRST and the removal is its fallback: if the
/// name is taken, the object at that name is OPENED relative to the directory
/// handle (refusing a directory or a reparse point, in the kernel, not in a
/// preceding check), deleted THROUGH THAT HANDLE, and the create is tried once
/// more. A name that is taken over in between is therefore not deleted; the
/// object this call opened is, and the second create fails loudly rather than
/// adopting anything.
#[cfg(windows)]
fn create_temp_in(
    root: Option<&File>,
    tmp: &Path,
    tmp_leaf: &std::ffi::OsStr,
) -> std::io::Result<File> {
    let root = root.ok_or_else(|| {
        std::io::Error::other("a Windows stage must hold its destination directory open")
    })?;
    match crate::win_private::create_private_in(root, tmp_leaf) {
        Ok(f) => Ok(f),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // WHOSE IS IT? (cycle 15, Codex Cycle 14 Priority 1: "create_temp_in
            // can remove an unproven pre-existing temporary object".)
            //
            // The name is taken. Cycle 14 opened that object relative to the
            // directory handle and deleted it -- which is a great deal better
            // than `remove_file(path)`, because it removes the object it
            // opened rather than whatever occupies the name a moment later,
            // and because the open refuses a directory. What it did not do is
            // establish that the object was THIS PROCESS'S to remove. A
            // temporary file left by a crash of ours is; a file another
            // account put at that name is not, and deleting it is acting on
            // something unexplained.
            //
            // So the object is identified through the handle that would delete
            // it, and a foreign one is REFUSED. The destination is untouched
            // and the staging never starts. In a data directory that is
            // properly owned this cannot arise -- nobody else can create
            // anything in it -- so the refusal costs a legitimate operator
            // nothing, and in a directory where it CAN arise, refusing is the
            // only safe answer.
            let user = crate::win_private::current_user()?;
            let victim =
                crate::win_nt::open_in(root, tmp_leaf, crate::win_nt::Open::ExistingForDelete)
                    .map_err(|why| {
                        std::io::Error::new(
                            why.kind(),
                            format!(
                                "{} already exists and could not be opened through the directory \
                         handle to find out whose it is, so this write was not started: \
                         {why}",
                                tmp.display()
                            ),
                        )
                    })?;
            let seen = crate::win_private::observe(&victim, &user).map_err(|why| {
                std::io::Error::new(
                    why.kind(),
                    format!(
                        "{} already exists and its owner could not be read, so it is not \
                         established that it is this process's to remove and this write \
                         was not started: {why}",
                        tmp.display()
                    ),
                )
            })?;
            // THE OWNER, AND ONLY THE OWNER -- and this condition was wrong
            // when it was written, which 120 runs out of 120 then said.
            //
            // It read `!seen.owner_is_caller || !seen.foreign_grants.is_empty()`:
            // a file granted to anybody other than this account was treated as
            // "not this account's". That is not what a grant means. MEASURED:
            // `w122` stages into a directory under `%LOCALAPPDATA%\Temp`, and
            // on this host that directory carries an inherited grant to a
            // group this build counts as foreign (`CodexSandboxUsers`; the
            // same grant is the subject of the Gate A finding). Every file
            // created there -- including the stale temporary this test writes
            // with `std::fs::write`, in this very process -- therefore read as
            // foreign, and staging refused with
            //
            //     ... already exists and is not this account's
            //
            // for a file the refusing process had itself just created. A check
            // that refuses the ordinary case is not a strict check; it is a
            // broken one, and an operator who meets it learns to work around
            // the thing it protects.
            //
            // The question this code has to answer is "is this object MINE to
            // remove", and on Windows that question is answered by the owner.
            // Who ELSE may read it does not bear on it: a file I own and a
            // group may read is still a file I created and may delete, and the
            // contents are never trusted here -- the object is deleted, not
            // read. Ownership is also the only fact that attributes the object
            // at all, because in a directory where `CREATOR OWNER` inheritance
            // applies the creator is the owner, so "I own it" is as close to "I
            // made it" as a filesystem will say.
            //
            // The correction cycle 14 needed is still made: the old code
            // deleted whatever was at the name without asking whose it was.
            // This asks, through the handle that would do the deleting.
            if !seen.owner_is_caller {
                return Err(std::io::Error::other(format!(
                    "{} already exists and is not this account's: it was NOT removed, \
                     nothing was staged and the destination is unchanged. Remove it \
                     yourself once you know what put it there.",
                    tmp.display()
                )));
            }
            crate::win_nt::delete_by_handle(&victim).map_err(|why| {
                std::io::Error::new(
                    why.kind(),
                    format!(
                        "{} already exists and could not be removed through a handle on it, \
                         so this write was not started: {why}",
                        tmp.display()
                    ),
                )
            })?;
            drop(victim);
            crate::win_private::create_private_in(root, tmp_leaf).map_err(|why| {
                std::io::Error::new(
                    why.kind(),
                    format!(
                        "{} could not be created even after the stale temporary file was \
                         removed: {why}",
                        tmp.display()
                    ),
                )
            })
        }
        Err(e) => Err(e),
    }
}

/// REMOVE A TEMPORARY LEFT BEHIND BY AN INTERRUPTED COMMIT, AND SAY WHETHER
/// THERE WAS ONE. Answers `false` when there is nothing there.
///
/// WHY THIS EXISTS (cycle 18, Priority 3: "Define and implement safe recovery
/// behavior for the remaining interruption window").
///
/// [`stage_volatile`] makes a staged temporary die with the process that made
/// it, and W140 measures that: a child killed before the commit leaves NOTHING
/// on disk. The mark has to come off one syscall before the rename, though, so
/// there is a window -- two syscalls wide -- in which a kill leaves the
/// temporary behind, and W140 measures that too. On the decrypt path those
/// bytes are PLAINTEXT KEY MATERIAL.
///
/// Until this cycle the only thing that removed such a file was the NEXT SAVE,
/// through [`create_temp_in`]'s `AlreadyExists` arm. A participant whose
/// `wallet decrypt` was interrupted and who then simply ran the node would
/// leave it on disk indefinitely. So the removal is also available on its own,
/// and `Node::start` calls it.
///
/// IT IS THE SAME REMOVAL, NOT A SECOND ONE. The object is opened through the
/// destination's directory handle, identified through the handle that would
/// delete it, and refused if this account does not own it -- the rule cycle 15
/// established, with cycle 15's reasons. Nothing here reads the file: a
/// temporary that may hold key material is deleted, never inspected.
///
/// A LIVE WRITER'S TEMPORARY IS NOT TOUCHED. `create_private_in` holds its
/// staging handle without sharing delete, so this open fails rather than
/// racing it, and the error is returned rather than swallowed.
#[cfg(windows)]
pub(crate) fn remove_stale_temp(path: &Path) -> std::io::Result<bool> {
    let tmp = temp_path(path);
    let tmp_leaf = leaf_of(&tmp)?;
    let root = open_root(path)?;
    let root = root.as_ref().ok_or_else(|| {
        std::io::Error::other("a Windows sweep must hold the destination directory open")
    })?;
    let victim =
        match crate::win_nt::open_in(root, &tmp_leaf, crate::win_nt::Open::ExistingForDelete) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!(
                        "{} exists but could not be opened through the directory handle, so \
                         it was NOT removed: {e}",
                        tmp.display()
                    ),
                ));
            }
        };
    let user = crate::win_private::current_user()?;
    let seen = crate::win_private::observe(&victim, &user).map_err(|e| {
        std::io::Error::new(
            e.kind(),
            format!(
                "{} exists and its owner could not be read, so it is not established that \
                 it is this process's to remove and it was NOT removed: {e}",
                tmp.display()
            ),
        )
    })?;
    if !seen.owner_is_caller {
        return Err(std::io::Error::other(format!(
            "{} is not this account's: it was NOT removed. Remove it yourself once you \
             know what put it there.",
            tmp.display()
        )));
    }
    crate::win_nt::delete_by_handle(&victim).map_err(|e| {
        std::io::Error::new(
            e.kind(),
            format!(
                "{} could not be removed through a handle on it: {e}",
                tmp.display()
            ),
        )
    })?;
    Ok(true)
}

/// Elsewhere there is no handle-relative open, and no delete-on-close either,
/// so the temporary is removed by name. `remove_file` does not follow a
/// symlink, and the destination is untouched.
#[cfg(not(windows))]
pub(crate) fn remove_stale_temp(path: &Path) -> std::io::Result<bool> {
    let tmp = temp_path(path);
    match std::fs::remove_file(&tmp) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        // THE REFUSAL NAMES THE OBJECT. This was a bare `Err(e)`, and the
        // Windows arm above has always wrapped its failures with
        // `tmp.display()`. The node turns this into
        // `NodeError::WalletTempNotRemoved`, whose whole purpose is to send an
        // operator to look at a specific file beside their wallet -- and on
        // Linux it told them only "Is a directory (os error 21)", which names
        // nothing. `wt802` requires the name and caught this on the first
        // hosted Linux run that reached it.
        //
        // The wording matches the Windows arm so the two platforms refuse in
        // the same voice. Nothing about WHAT is removed changes: the object is
        // still left exactly where it was, and the node still declines to run.
        Err(e) => Err(std::io::Error::new(
            e.kind(),
            format!(
                "{} exists but could not be removed, so it was NOT removed: {e}",
                tmp.display()
            ),
        )),
    }
}

/// Elsewhere there is no handle-relative creation, so this is the behaviour
/// that was there before -- and it keeps the exclusive create first, which
/// costs nothing and removes the unconditional unlink.
#[cfg(not(windows))]
fn create_temp_in(
    _root: Option<&File>,
    tmp: &Path,
    _tmp_leaf: &std::ffi::OsStr,
) -> std::io::Result<File> {
    match create_private(tmp) {
        Ok(f) => Ok(f),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(tmp)?;
            create_private(tmp)
        }
        Err(e) => Err(e),
    }
}

impl Staged {
    /// The temporary file's path.
    pub(crate) fn temp(&self) -> &Path {
        &self.tmp
    }

    /// Does the temporary NAME still refer to the object [`stage`] created?
    ///
    /// Called before every operation that acts on `tmp` by name. A mismatch
    /// means something replaced the staged file, and the answer is always to
    /// refuse and change nothing: the destination is left as it was and the
    /// substituted file is left alone, because it is not ours to delete.
    /// Is this `Staged`'s own object still the entry named `tmp_leaf` in the
    /// directory it was staged in?
    ///
    /// ASKED OF THE HANDLE, NOT OF THE NAME, so it can be asked while the
    /// object is delete-pending -- which is the whole point of it, and which
    /// W139 measured before this was written. Both paths come back from the
    /// same normalizing API, so they are compared as the kernel spells them
    /// rather than as a caller happened to.
    ///
    /// Like [`same_object`], this is a NOTICE and not what makes the install
    /// safe: the rename is handle-bound and moves this object whatever the
    /// directory looks like. What it catches is a directory in which the
    /// staged object has been moved or renamed under the process that made
    /// it, which is not a directory to keep keys in.
    #[cfg(windows)]
    fn still_at_its_staged_name(&self) -> std::io::Result<()> {
        let root = self.root.as_ref().ok_or_else(|| {
            std::io::Error::other("a Windows stage must hold its destination directory open")
        })?;
        let here = crate::win_private::final_path_of(&self.file)?;
        let dir = crate::win_private::final_path_of(root)?;
        if here.parent() == Some(dir.as_path())
            && here.file_name() == Some(self.tmp_leaf.as_os_str())
        {
            return Ok(());
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!(
                "{:?} in {} is no longer the file this process created and verified -- it \
                 has been replaced, moved or renamed since it was written, and the object \
                 that was staged is now at {}. Nothing was installed and nothing was \
                 removed: the file now at that name is not this process's to delete. The \
                 destination is unchanged.",
                self.tmp_leaf,
                dir.display(),
                here.display()
            ),
        ))
    }

    #[cfg(not(windows))]
    fn still_at_its_staged_name(&self) -> std::io::Result<()> {
        // No delete disposition to clear here, so the name-based check in
        // `install` runs at the same moment it always did.
        Ok(())
    }

    #[cfg(not(windows))]
    fn same_object(&self) -> std::io::Result<()> {
        let now = self.identity_of_temp().map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!(
                    "{} was staged and verified, but its identity could not be read back \
                     before it was used, so it is not established that it is still the file \
                     that was written: {e}",
                    self.tmp.display()
                ),
            )
        })?;
        if now != self.id {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "{} is no longer the file this process created and verified -- it has \
                     been replaced since it was written. Nothing was installed and nothing \
                     was removed: the file now at that name is not this process's to delete. \
                     The destination is unchanged.",
                    self.tmp.display()
                ),
            ));
        }
        Ok(())
    }

    /// What object the temporary NAME refers to now, looked up inside the
    /// directory this `Staged` holds open.
    ///
    /// NOT COMPILED ON WINDOWS SINCE CYCLE 18. The Windows install path no
    /// longer asks what a NAME refers to: `still_at_its_staged_name` asks the
    /// open handle where it is instead, because a name cannot be opened while
    /// its object is delete-pending (W134, W139). The handle-bound variant
    /// this comment used to describe is therefore gone rather than left
    /// unreachable, and W104 to W106 -- a substituted temp is still a refusal
    /// -- pass through the new check.
    ///
    /// What remains is the ordinary pathname lookup, for the platforms that
    /// have no delete disposition and no window to shrink.
    #[cfg(not(windows))]
    fn identity_of_temp(&self) -> std::io::Result<FileId> {
        identity_of_path(&self.tmp)
    }

    /// The handle on the destination's DIRECTORY, so a caller's policy
    /// decision can be about the object the install will use.
    ///
    /// ADDED 2026-12-02 cycle 14. `decrypt` checked the destination by path and
    /// then installed a plaintext wallet through a second resolution of that
    /// path; Codex held that the check did not bind the install. With this, the
    /// last check before the commit is about this handle.
    #[cfg(windows)]
    pub(crate) fn destination_dir(&self) -> Option<&File> {
        self.root.as_ref()
    }

    /// Is the temporary marked so that it cannot outlive this process?
    ///
    /// `false` for an ordinary [`stage`], and `false` on every platform that
    /// has no delete-on-close. A caller that wants the property ASKS, rather
    /// than inferring it from which constructor it called.
    #[cfg(test)]
    pub(crate) fn is_volatile(&self) -> bool {
        self.volatile.get()
    }

    /// Clear the delete-on-close mark, so the temporary can survive long
    /// enough to BECOME the destination.
    ///
    /// CALLED IMMEDIATELY BEFORE THE INSTALL AND NOWHERE ELSE. Two reasons,
    /// both measured in W134:
    ///
    /// 1. A delete-pending NAME cannot be opened. `install` begins with
    ///    `same_object`, which opens `tmp_leaf` inside the directory handle to
    ///    read back the staged file's identity. With the mark still set that
    ///    open is refused and the install fails -- so clearing it is not a
    ///    nicety, it is what makes the install reachable at all.
    /// 2. A file whose mark is still set VANISHES when its last handle closes.
    ///    `commit_keeping_handle` hands the handle back and the caller goes on
    ///    using it; the wallet store narrows and confirms the installed file's
    ///    DACL through exactly that handle. A wallet installed with the mark
    ///    still set would be deleted the moment that handle was dropped.
    ///
    /// LATE IS THE POINT. Everything before the install -- the owner change,
    /// the readback, the decode comparison, the destination check -- happens
    /// with the mark still on, and every one of those steps can fail or panic.
    /// The window where a crash leaves the file behind is from here to the
    /// rename, which is one syscall.
    ///
    /// A failure to clear is an error and the install does not proceed: the
    /// alternative is installing a wallet that is already condemned.
    fn settle(&self) -> std::io::Result<()> {
        if !self.volatile.get() {
            return Ok(());
        }
        #[cfg(windows)]
        {
            may_outlive_process(&self.file).map_err(|e| {
                std::io::Error::new(
                    e.kind(),
                    format!(
                        "{} was staged so that it could not outlive this process, and that \
                         mark could not be cleared, so it cannot be installed -- a file \
                         installed with it still set would be deleted as soon as the last \
                         handle on it closed. Nothing was installed: {e}",
                        self.path.display()
                    ),
                )
            })?;
        }
        self.volatile.set(false);
        Ok(())
    }

    /// The handle on the staged file, for a caller that must inspect the
    /// object itself rather than its name — the wallet store's permission
    /// confirmation, which has to run before the rename to be able to refuse.
    pub(crate) fn file_handle(&self) -> &File {
        &self.file
    }

    /// Read the staged bytes back from the file itself, for a caller that
    /// verifies before it commits.
    pub(crate) fn read_back(&mut self) -> std::io::Result<Zeroizing<Vec<u8>>> {
        let mut out = Zeroizing::new(Vec::new());
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_to_end(&mut out)?;
        Ok(out)
    }

    /// Set the final mode (Unix; a no-op elsewhere).
    pub(crate) fn set_mode(&self, mode: u32) -> std::io::Result<()> {
        set_mode(&self.file, mode)?;
        self.mode.set(Some(mode));
        Ok(())
    }

    /// Give the staged file the owner and group `owner` names, when they are
    /// not already this process's. Fails — and nothing is in place yet — when
    /// this process may not.
    pub(crate) fn set_owner(&self, owner: Option<(u32, u32)>) -> std::io::Result<()> {
        set_owner(&self.file, owner)
    }

    /// Rename the staged file over the destination, after `fsync`ing any
    /// metadata change. The parent directory is not synced; see [`sync_parent`].
    ///
    /// THE OBJECT INSTALLED IS CHECKED TO BE THE OBJECT STAGED, immediately
    /// before the rename — see [`Staged::same_object`] and [`FileId`]. Until
    /// 2026-12-02 this was a bare `rename` by name, so a caller that had
    /// verified the staged bytes through the handle could still install a
    /// different file.
    pub(crate) fn commit(self) -> std::io::Result<()> {
        self.commit_keeping_handle().map(|_| ())
    }

    /// As [`Staged::commit`], and hands back the handle, which now refers to
    /// the INSTALLED file.
    ///
    /// WHY A CALLER WOULD WANT IT (Codex Cycle 12, "its final pathname lookup
    /// does not prove the installed wallet is that same object"). The wallet
    /// store confirms the staged file's permissions through the handle before
    /// committing, and then used to re-open the installed wallet BY PATH to
    /// confirm them again. Two lookups, one object, and no way to know they
    /// agreed. After a handle-bound rename the handle is still on the object
    /// that is now the wallet, so the second confirmation can be made about
    /// the same thing as the first -- which is the only way the second one
    /// says anything the first did not.
    pub(crate) fn commit_keeping_handle(self) -> std::io::Result<File> {
        // A FAILED FLUSH CLEANS UP TOO (cycle 16, Codex cycle 15 section 3:
        // "returns immediately on its initial `sync_all` failure, before
        // cleanup"). This was `self.file.sync_all()?`. The `?` returned with
        // the staged temporary still on disk -- and on the decrypt path that
        // temporary holds PLAINTEXT KEY MATERIAL. Owner-only creation limits
        // who can read it; it does not stop it persisting after the operation
        // that made it has failed. Every other error path here already swept
        // it; the first one did not, because a `?` is easy to write and reads
        // like the others.
        if let Err(e) = self.file.sync_all() {
            self.remove_our_temp();
            return Err(e);
        }
        // THE IDENTITY CHECK HAPPENS BEFORE THE MARK COMES OFF (cycle 18).
        //
        // The cycle-17 review: "`commit_keeping_handle` still clears delete
        // disposition before `install` reopens the temporary leaf for its
        // identity check and then renames it. A process interruption in that
        // interval can leave a protected plaintext temporary." It asked for
        // the identity verification to move ahead of the clear "where
        // feasible".
        //
        // It was not feasible BY NAME, and that is measured, not assumed:
        // W134 and W139 both show a delete-pending name is not openable, so
        // `same_object` -- which opens `tmp_leaf` -- cannot run while the mark
        // is set. W139 measured the way through: the OPEN HANDLE still
        // answers `GetFinalPathNameByHandleW` while delete-pending, and
        // answers with the same path it gave before the mark. So the question
        // is asked of the handle instead of the name.
        //
        // WHAT THIS BUYS. The interval in which a crash leaves an unmarked
        // plaintext temporary on disk was: clear the mark, open a name,
        // compare two identities, rename. It is now: clear the mark, rename.
        // The interval is not closed -- see `stage_volatile` -- but it is as
        // short as two syscalls can make it.
        if let Err(e) = self.still_at_its_staged_name() {
            self.remove_our_temp();
            return Err(e);
        }
        // THE MARK COMES OFF HERE, ONE SYSCALL BEFORE THE RENAME. See
        // `Staged::settle`: a file installed while still marked would be
        // deleted the moment the handle this function hands back was dropped.
        if let Err(e) = self.settle() {
            self.remove_our_temp();
            return Err(e);
        }
        if let Err(e) = self.install() {
            // THE TEMP IS CLEANED UP HERE, not by the caller. It used to be
            // `remove_file(tmp)` at each call site, by name, after `commit`
            // had consumed the `Staged` and with it the identity that made
            // the removal safe. Doing it here keeps the handle in scope.
            self.remove_our_temp();
            return Err(e);
        }
        Ok(self.into_file())
    }

    /// Put the staged object at the destination, replacing what is there.
    ///
    /// NEITHER END IS A PATH ON WINDOWS. The source is this `Staged`'s own
    /// handle and the destination is a name resolved against the directory
    /// handle [`stage`] opened, so there is no lookup left to redirect and no
    /// identity comparison to race: the object installed IS the object
    /// staged, by construction. Until 2026-12-02 this was
    /// `same_object()` followed by `std::fs::rename` -- a comparison and a
    /// rename, two syscalls, with a window between them that the comparison
    /// could only narrow.
    #[cfg(windows)]
    fn install(&self) -> std::io::Result<()> {
        // THE IDENTITY CHECK MOVED OUT OF HERE IN CYCLE 18, and the reason is
        // the cycle-17 review's wallet finding. It used to be
        // `self.same_object()?` on this line: an open of `tmp_leaf` BY NAME,
        // which cannot be done while the object is delete-pending, which is
        // why `commit_keeping_handle` had to clear the mark BEFORE calling
        // this -- opening a crash window in which protected plaintext could
        // be left on disk with nothing arranged to remove it.
        //
        // `Staged::still_at_its_staged_name` now asks the same question of
        // the HANDLE, before the mark comes off (W139 measured that a
        // delete-pending handle still answers it). The notice this check gave
        // is kept; the window it forced open is not.
        //
        // Nothing about the install's safety rested on it: the rename below
        // is handle-bound and moves THIS object whatever the directory looks
        // like. W104-W106 still assert that a disturbed directory refuses and
        // leaves the existing wallet exactly as it was.
        // `root` IS PASSED NOW, AND THAT IS THE CYCLE-14 CORRECTION.
        //
        // Cycle 13 could not hand the directory to the rename:
        // `SetFileInformationByHandle` refuses a non-NULL `RootDirectory` with
        // ERROR_INVALID_PARAMETER, measured. So the handle was held as a LEASE
        // -- it stopped the immediate parent being renamed or deleted -- and
        // the destination stayed a full path. Codex's cycle-13 review held
        // that: a lease on the immediate parent says nothing about an
        // ANCESTOR, and the path was re-resolved through every ancestor here.
        //
        // `win_nt::rename_in` goes through `NtSetInformationFile`, which does
        // take a `RootDirectory`. Both ends of this rename are now handles:
        // the source is `self.file` and the destination is (`root`, `leaf`).
        // There is no path to resolve, so there is no ancestor to substitute
        // and no junction to insert -- and no check to race, because there is
        // no check.
        //
        // CYCLE 16: THE `RootDirectory` IS GONE, AND SO IS THE DEFECT IT
        // CAUSED. Passing this directory as `RootDirectory` is what Codex
        // reproduced failing with `STATUS_INVALID_HANDLE` -- Win32 error 6 --
        // on an independently built candidate, twice, in W116 and in a
        // disposable `veltris-node init` that then created no wallet at all.
        // `rename_in_own_dir` renames within the directory the source file
        // object is ALREADY in, which needs no directory argument. Every
        // property this comment claims above is kept: still no path, still no
        // ancestor, still no check to race. One thing is gained -- there is no
        // longer a destination directory that a caller could get wrong.
        //
        // THE DIRECTORY HANDLE IS STILL REQUIRED, AND STILL DOES TWO JOBS. It
        // is what `same_object` above resolves the temporary's name against,
        // so "the staged object is an entry of THIS directory" is established
        // immediately before the rename; and its share mode omits
        // `FILE_SHARE_DELETE`, so while it is held the directory cannot be
        // renamed or removed underneath the install. A stage that does not
        // hold it is refused rather than installed.
        if self.root.is_none() {
            return Err(std::io::Error::other(
                "a Windows stage must hold its destination directory open",
            ));
        }
        crate::win_nt::rename_in_own_dir(&self.file, &self.leaf, true)
    }

    /// The identity-checked rename, for platforms with no handle-bound one.
    #[cfg(not(windows))]
    fn install(&self) -> std::io::Result<()> {
        self.same_object()?;
        std::fs::rename(&self.tmp, &self.path)
    }

    /// Take the handle out. Sound because `Staged` has no `Drop`: there is no
    /// cleanup to skip by moving a field out of it.
    fn into_file(self) -> File {
        self.file
    }

    /// Put the staged file in place **only if nothing is at the destination**
    /// — a file, a directory, a symlink (even a dangling one) or anything
    /// else — for a file that must never replace another (a new `node.toml`).
    ///
    /// - Linux: `renameat2(RENAME_NOREPLACE)`, one atomic step that refuses
    ///   with `AlreadyExists` if the name is taken. The destination appears
    ///   complete or not at all.
    /// - Elsewhere, or on a filesystem that does not support no-replace
    ///   renames: the staged bytes are written by exclusive creation directly
    ///   at the destination (`create_new`, which also refuses any existing
    ///   name), `fsync`ed, and removed again if writing fails. A crash during
    ///   that write can leave a partial file there, which never parses as a
    ///   configuration; this is the behaviour before the staged form existed.
    ///
    /// Never an overwriting rename and never a hard link. On error the temp
    /// is the caller's to abandon; on success it is gone. The parent directory
    /// is not synced; see [`sync_parent`].
    pub(crate) fn commit_no_replace(mut self) -> std::io::Result<()> {
        self.file.sync_all()?;
        #[cfg(test)]
        if let Some(bytes) = RACE_BEFORE_INSTALL.with(|r| r.borrow_mut().take()) {
            std::fs::write(&self.path, bytes)?;
        }
        #[cfg(target_os = "linux")]
        {
            #[cfg(test)]
            let forced = FORCE_DIRECT_INSTALL.with(|f| f.get());
            #[cfg(not(test))]
            let forced = false;
            if !forced {
                match rename_no_replace(&self.tmp, &self.path) {
                    Ok(()) => return Ok(()),
                    Err(e) if !no_replace_unsupported(&e) => return Err(e),
                    Err(_) => {}
                }
            }
        }
        let bytes = self.read_back()?;
        // THE DESTINATION IS CREATED INSIDE THE HELD DIRECTORY, and the
        // cleanup below removes THE OBJECT THIS CALL CREATED rather than
        // whatever occupies its name afterwards. Codex's cycle-13 finding named
        // both halves: "`commit_no_replace` has path-based cleanup on failure",
        // and the create it cleans up after was a pathname create.
        let mut out = create_destination(self.root.as_ref(), &self.path, &self.leaf)?;
        let written = match self.mode.get() {
            Some(mode) => set_mode(&out, mode),
            None => Ok(()),
        }
        .and_then(|()| out.write_all(&bytes))
        .and_then(|()| out.sync_all());
        if let Err(e) = written {
            // BY HANDLE, BEFORE THE HANDLE IS DROPPED. The previous order was
            // `drop(out)` and then `remove_file(&self.path)`: the handle that
            // identified the object was released first, and the removal was
            // then a fresh lookup of a name this process had just proved it
            // could not finish writing. If anything took that name in between,
            // the cleanup deleted it.
            let removed = remove_created(&out, &self.path);
            drop(out);
            if let Err(why) = removed {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!(
                        "{} could not be written ({e}) and the partial file could not be \
                         removed through its own handle either ({why}), so it may still be \
                         there",
                        self.path.display()
                    ),
                ));
            }
            return Err(e);
        }
        // CLEANUP REMOVES THE OBJECT THIS CALL CREATED, OR NOTHING. A temp
        // that has been replaced since it was written is not this process's to
        // delete, and deleting it would destroy something another process
        // owns. The bytes are already installed at this point, so a
        // substituted temp left behind is untidy, not unsafe.
        self.remove_our_temp();
        Ok(())
    }

    /// Remove the temp this call created.
    ///
    /// By identity, not by name: see [`Staged::remove_our_temp`].
    pub(crate) fn abandon(self) {
        self.remove_our_temp();
    }

    /// Remove `tmp` only if it is still the object [`stage`] created.
    ///
    /// Until 2026-12-02 both cleanup paths were `remove_file(&self.tmp)` by
    /// name, so a temp that had been replaced was deleted anyway — this
    /// process destroying a file it did not create, which is precisely what
    /// this module's header promises it never does.
    #[cfg(windows)]
    fn remove_our_temp(&self) {
        // BY HANDLE, so there is no name to be substituted and no identity to
        // compare. The object goes when the last handle on it closes, which
        // is when this `Staged` is dropped -- a moment later than the old
        // `remove_file`, and on the right object, which is the trade worth
        // making. A failure is deliberately ignored: this runs on paths that
        // are already returning an error, and a temp left behind is private
        // and unlinked by the next save.
        let _ = crate::win_private::delete_by_handle(&self.file);
    }

    #[cfg(not(windows))]
    fn remove_our_temp(&self) {
        if self.same_object().is_ok() {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

/// `renameat2(old, new, RENAME_NOREPLACE)`, by system call so it does not
/// depend on the C library's wrapper.
#[cfg(target_os = "linux")]
fn rename_no_replace(old: &Path, new: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let old = CString::new(old.as_os_str().as_bytes())?;
    let new = CString::new(new.as_os_str().as_bytes())?;
    // SAFETY: two valid NUL-terminated paths, relative to the working
    // directory; the kernel copies them and keeps no reference.
    let r = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            old.as_ptr(),
            libc::AT_FDCWD,
            new.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The kernel or filesystem cannot do a no-replace rename (not that the name
/// is taken).
#[cfg(target_os = "linux")]
fn no_replace_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::EOPNOTSUPP)
    )
}

/// `fsync` the directory holding `path`, so a rename or a new name in it is
/// durable. Errors are returned; a caller that has always treated this as best
/// effort may ignore them.
pub(crate) fn sync_parent(path: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    PARENT_SYNCS.with(|c| c.set(c.get() + 1));
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => sync_dir(dir),
        _ => sync_dir(Path::new(".")),
    }
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Directories cannot be opened for `fsync` on Windows; the rename itself is
/// what the platform offers.
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Create a file exclusively at mode 0600, readable back through the handle.
/// An existing object at `path` — file, directory, symlink, even a dangling
/// one — is refused.
#[cfg(unix)]
pub(crate) fn create_private(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Windows: an explicit owner-only DACL, verified from the handle.
///
/// UNTIL 2026-12-01 THIS WAS A PLAIN `create_new`, so the file carried only
/// the ACL it inherited from its directory and "private" was not true of it.
/// Every sensitive file this client writes comes through here — the wallet,
/// the temporary file behind every atomic wallet write (see [`stage`]), the
/// plaintext backup `wallet encrypt` makes and the plaintext wallet
/// `wallet decrypt` writes — so one permissive directory made all of them
/// readable by whoever that directory admitted. `C:\tmp` on the host this was
/// measured on is such a directory, which is why the participant instructions
/// already warn about it by name.
///
/// [`crate::win_private::create_private`] creates the file with a protected
/// DACL naming only this user and then reads the descriptor back from the
/// handle it holds, removing the file if it cannot be shown to be private. It
/// keeps `CREATE_NEW`: an existing name is still an error, so no wallet is
/// ever written over.
#[cfg(windows)]
pub(crate) fn create_private(path: &Path) -> std::io::Result<File> {
    crate::win_private::create_private(path)
}

/// Neither Unix nor Windows: no mechanism, and nothing is claimed.
#[cfg(not(any(unix, windows)))]
pub(crate) fn create_private(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}

fn set_private(f: &File) -> std::io::Result<()> {
    set_mode(f, 0o600)
}

#[cfg(unix)]
fn set_mode(f: &File, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    f.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_f: &File, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// Give `f` the owner and group `owner` names, when they are not already
/// this process's effective ones.
#[cfg(unix)]
pub(crate) fn set_owner(f: &File, owner: Option<(u32, u32)>) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let Some((uid, gid)) = owner else {
        return Ok(());
    };
    // SAFETY: getters with no arguments.
    let (euid, egid) = unsafe { (libc::geteuid(), libc::getegid()) };
    if (uid, gid) == (euid, egid) {
        return Ok(());
    }
    // SAFETY: fchown on a descriptor this process owns.
    if unsafe { libc::fchown(f.as_raw_fd(), uid, gid) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn set_owner(_f: &File, _owner: Option<(u32, u32)>) -> std::io::Result<()> {
    Ok(())
}

/// What is at `path`, judged without following a symlink.
pub(crate) enum Existing {
    /// Nothing.
    Missing,
    /// A regular file: its mode bits and owner (Unix; zeros elsewhere).
    File {
        /// Permission bits.
        mode: u32,
        /// Owner and group.
        owner: (u32, u32),
    },
    /// A symlink, directory, or anything else that is not a regular file.
    Other,
}

/// Inspect `path` with `symlink_metadata`.
pub(crate) fn existing(path: &Path) -> std::io::Result<Existing> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Existing::Missing),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_file() {
        return Ok(Existing::Other);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(Existing::File {
            mode: meta.mode() & 0o7777,
            owner: (meta.uid(), meta.gid()),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(Existing::File {
            mode: 0,
            owner: (0, 0),
        })
    }
}

/// The highest mode `node.toml` is given: owner read/write, group read.
pub(crate) const CONFIG_MODE_CAP: u32 = 0o640;

/// Replace the configuration file at `path` with `bytes`, atomically.
///
/// - `path` must be a regular file or absent: a symlink or anything else is
///   refused, never written through.
/// - Mode: an existing file keeps its permission bits, minus anything beyond
///   0640 (never loosened, never executable); a new file is 0640.
/// - Owner: an existing file keeps its owner and group; if this process may
///   not give them to the new file, nothing is replaced.
/// - Any failure before the rename leaves the old file intact and removes the
///   temp this call created. The parent directory is `fsync`ed after the
///   rename, and its failure is returned.
pub(crate) fn replace_config(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let (mode, owner) = match existing(path)? {
        Existing::Missing => (CONFIG_MODE_CAP, None),
        Existing::File { mode, owner } => (mode & CONFIG_MODE_CAP, Some(owner)),
        Existing::Other => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file (a symlink or special file is never written through)",
            ));
        }
    };
    let staged = stage(path, bytes)?;
    let prepared = staged
        .set_mode(mode)
        .and_then(|()| staged.set_owner(owner))
        .and_then(|()| fault(FaultPoint::ConfigBeforeRename));
    if let Err(e) = prepared {
        staged.abandon();
        return Err(e);
    }
    // `commit` cleans up its own temp on failure, by identity. This used to
    // be a `remove_file` by name here, after the `Staged` was gone.
    staged.commit()?;
    sync_parent(path)?;
    fault(FaultPoint::ConfigAfterRename)
}

/// Where a test may make [`replace_config`] fail.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FaultPoint {
    /// After the temp is written and prepared, before the rename.
    ConfigBeforeRename,
    /// After the rename and the directory `fsync`.
    ConfigAfterRename,
}

#[cfg(test)]
thread_local! {
    /// Test-only: fail [`replace_config`] at this point, on this thread.
    pub(crate) static FAULT: std::cell::Cell<Option<FaultPoint>> =
        const { std::cell::Cell::new(None) };
    /// Test-only: another process creates the destination with these bytes
    /// between staging and [`Staged::commit_no_replace`].
    pub(crate) static RACE_BEFORE_INSTALL: std::cell::RefCell<Option<Vec<u8>>> =
        const { std::cell::RefCell::new(None) };
    /// Test-only: take the exclusive-create path, as on a filesystem without
    /// no-replace renames.
    pub(crate) static FORCE_DIRECT_INSTALL: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    /// Test-only: how many parent-directory `fsync`s this thread made.
    pub(crate) static PARENT_SYNCS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn fault(at: FaultPoint) -> std::io::Result<()> {
    #[cfg(test)]
    if FAULT.with(|f| f.get()) == Some(at) {
        return Err(std::io::Error::other(format!("injected at {at:?}")));
    }
    let _ = at;
    Ok(())
}

#[cfg(all(test, windows))]
mod win_tests {
    include!("fs_atomic_win_tests.rs");
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    fn scratch(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let d =
            std::env::temp_dir().join(format!("vltr_fsat_{tag}_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn mode(p: &Path) -> u32 {
        std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
    }

    fn chmod(p: &Path, m: u32) {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    }

    #[test]
    fn a_new_config_is_complete_and_0640() {
        let d = scratch("new");
        let p = d.join("node.toml");
        replace_config(&p, b"new = 1\n").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new = 1\n");
        assert_eq!(mode(&p), 0o640);
        assert!(!temp_path(&p).exists());
    }

    #[test]
    fn an_existing_mode_is_kept_but_never_beyond_0640() {
        let d = scratch("modes");
        let p = d.join("node.toml");
        for (before, after) in [
            (0o600, 0o600),
            (0o640, 0o640),
            (0o644, 0o640),
            (0o666, 0o640),
            (0o755, 0o640),
            (0o700, 0o600),
            (0o400, 0o400),
        ] {
            std::fs::write(&p, b"old").unwrap();
            chmod(&p, before);
            replace_config(&p, b"replaced").unwrap();
            assert_eq!(mode(&p), after, "{before:o}");
            assert_eq!(std::fs::read(&p).unwrap(), b"replaced");
        }
    }

    #[test]
    fn the_owner_is_kept() {
        use std::os::unix::fs::MetadataExt;
        let d = scratch("owner");
        let p = d.join("node.toml");
        std::fs::write(&p, b"old").unwrap();
        let before = std::fs::metadata(&p).unwrap();
        replace_config(&p, b"new").unwrap();
        let after = std::fs::metadata(&p).unwrap();
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
    }

    #[test]
    fn a_failure_before_the_rename_keeps_the_old_file_and_removes_the_temp() {
        let d = scratch("pre");
        let p = d.join("node.toml");
        std::fs::write(&p, b"old bytes").unwrap();
        chmod(&p, 0o640);
        FAULT.with(|f| f.set(Some(FaultPoint::ConfigBeforeRename)));
        let r = replace_config(&p, b"new bytes");
        FAULT.with(|f| f.set(None));
        assert!(r.is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"old bytes");
        assert!(!temp_path(&p).exists());
        // After the rename: the new file is complete even though an error is
        // reported.
        FAULT.with(|f| f.set(Some(FaultPoint::ConfigAfterRename)));
        let r = replace_config(&p, b"new bytes");
        FAULT.with(|f| f.set(None));
        assert!(r.is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"new bytes");
    }

    #[test]
    fn a_symlink_or_special_file_is_never_written_through() {
        let d = scratch("links");
        let target = d.join("target");
        std::fs::write(&target, b"untouched").unwrap();
        let p = d.join("node.toml");
        std::os::unix::fs::symlink(&target, &p).unwrap();
        assert!(replace_config(&p, b"x").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        assert!(
            std::fs::symlink_metadata(&p)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let dir_at = d.join("dir.toml");
        std::fs::create_dir(&dir_at).unwrap();
        assert!(replace_config(&dir_at, b"x").is_err());
        assert!(dir_at.is_dir());
    }

    #[test]
    fn the_temp_name_is_never_followed() {
        let d = scratch("tmps");
        let p = d.join("node.toml");
        std::fs::write(&p, b"old").unwrap();
        // A symlink at the temp name: the link is removed, its target untouched.
        let target = d.join("target");
        std::fs::write(&target, b"untouched").unwrap();
        std::os::unix::fs::symlink(&target, temp_path(&p)).unwrap();
        replace_config(&p, b"new").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        // A stale regular temp, also reachable by another name: unlinked, not
        // written into.
        std::fs::write(temp_path(&p), b"stale").unwrap();
        std::fs::hard_link(temp_path(&p), d.join("other")).unwrap();
        replace_config(&p, b"newer").unwrap();
        assert_eq!(std::fs::read(d.join("other")).unwrap(), b"stale");
        // A directory at the temp name: refused, the old file kept.
        std::fs::create_dir(temp_path(&p)).unwrap();
        assert!(replace_config(&p, b"never").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"newer");
        assert!(temp_path(&p).is_dir(), "not ours to remove");
    }

    #[test]
    fn staged_bytes_read_back() {
        let d = scratch("staged");
        let p = d.join("f");
        let mut s = stage(&p, b"staged").unwrap();
        assert_eq!(&s.read_back().unwrap()[..], b"staged");
        assert_eq!(mode(s.temp()), 0o600);
        s.abandon();
        assert!(!temp_path(&p).exists());
    }

    fn nlink(p: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(p).unwrap().nlink()
    }

    /// Both install paths: the no-replace rename, and exclusive creation.
    fn each_install_path(mut check: impl FnMut(&str)) {
        for direct in [false, true] {
            FORCE_DIRECT_INSTALL.with(|f| f.set(direct));
            check(if direct { "direct" } else { "rename" });
            FORCE_DIRECT_INSTALL.with(|f| f.set(false));
        }
    }

    #[test]
    fn a_new_file_is_installed_complete_with_its_mode_and_no_hard_link() {
        each_install_path(|how| {
            let d = scratch(&format!("new_{how}"));
            let p = d.join("node.toml");
            let s = stage(&p, b"complete = true\n").unwrap();
            s.set_mode(CONFIG_MODE_CAP).unwrap();
            s.commit_no_replace().unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), b"complete = true\n", "{how}");
            assert_eq!(mode(&p), 0o640, "{how}");
            assert_eq!(nlink(&p), 1, "{how}: one name, no hard link");
            assert!(!temp_path(&p).exists(), "{how}");
        });
    }

    #[test]
    fn an_existing_name_of_any_kind_is_never_replaced_or_followed() {
        each_install_path(|how| {
            let d = scratch(&format!("taken_{how}"));
            // A regular file.
            let p = d.join("file.toml");
            std::fs::write(&p, b"the operator's").unwrap();
            let s = stage(&p, b"ours").unwrap();
            let e = s.commit_no_replace().unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "{how}");
            assert_eq!(std::fs::read(&p).unwrap(), b"the operator's", "{how}");
            // A dangling symlink: refused, its target never created.
            let p = d.join("link.toml");
            std::os::unix::fs::symlink(d.join("nowhere"), &p).unwrap();
            assert!(
                stage(&p, b"ours").unwrap().commit_no_replace().is_err(),
                "{how}"
            );
            assert!(!d.join("nowhere").exists(), "{how}");
            assert!(
                std::fs::symlink_metadata(&p)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            // A directory.
            let p = d.join("dir.toml");
            std::fs::create_dir(&p).unwrap();
            assert!(
                stage(&p, b"ours").unwrap().commit_no_replace().is_err(),
                "{how}"
            );
            assert!(p.is_dir());
            // A FIFO: refused without being opened.
            let p = d.join("fifo.toml");
            let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: a valid path.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
            assert!(
                stage(&p, b"ours").unwrap().commit_no_replace().is_err(),
                "{how}"
            );
            assert!(std::fs::symlink_metadata(&p).unwrap().file_type().is_fifo());
        });
    }

    #[test]
    fn a_destination_created_after_staging_survives_unchanged() {
        each_install_path(|how| {
            let d = scratch(&format!("race_{how}"));
            let p = d.join("node.toml");
            let s = stage(&p, b"ours").unwrap();
            assert!(!p.exists(), "absent when staged");
            RACE_BEFORE_INSTALL.with(|r| *r.borrow_mut() = Some(b"created at T2".to_vec()));
            let e = s.commit_no_replace().unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists, "{how}");
            assert_eq!(std::fs::read(&p).unwrap(), b"created at T2", "{how}");
            assert_eq!(nlink(&p), 1, "{how}");
        });
    }
}
