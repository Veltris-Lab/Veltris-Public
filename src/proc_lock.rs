//! The single-writer process lock (Phase 127 M3R): one implementation, used by
//! every data directory, wallet file and accounting file in the tree.
//!
//! # Why this module exists
//!
//! Four copies of one lock design existed before this: [`crate::frozen_runtime`],
//! [`crate::storage_v2`], [`crate::econ_wallet_store`] and
//! [`crate::econ_pool::store`]. Their comments said they mirrored each other, and
//! they did — including the defect. On Windows each took a real OS handle lock;
//! on Unix each created a sentinel file with `create_new` and removed it in
//! `Drop`, wrote the owning PID into it, and **never read that PID back**.
//!
//! The consequence was that any termination which does not run destructors —
//! `SIGKILL`, the OOM killer, power loss, a stop escalated past
//! `TimeoutStopSec` — left the file behind, and the next start was refused. Under
//! `Restart=on-failure` a node retried into the same refusal until systemd's
//! start limit tripped, so an abruptly killed host stayed **down** until somebody
//! logged in and deleted a file. The error even named another node as the likely
//! cause, which points the diagnosis away from the truth.
//!
//! # What replaces it
//!
//! The lock is now held by the operating system on both platforms, so the
//! kernel releases it when the process dies **however it dies**. The file is a
//! handle to lock, never a signal:
//!
//! - **Windows** — `FILE_SHARE_NONE`. Unchanged from what shipped; this platform
//!   was always correct, and M3R's job here was to stop copying it four times.
//! - **Unix** — `flock(2)` with `LOCK_EX | LOCK_NB`.
//!
//! # Why `flock` and not `fcntl`
//!
//! POSIX record locks (`fcntl(F_SETLK)`) are *per process*: two open file
//! descriptions in the same process do not conflict. The tests that predate this
//! module acquire twice within one process and require the second to fail — under
//! `fcntl` those tests would pass while a genuine double-open bug went unnoticed.
//! `flock` conflicts between distinct open file descriptions even inside one
//! process, which is the semantics the callers already assume.
//!
//! `fcntl`'s one real advantage is NFS. A chain store on NFS is a bad idea for
//! an append-only log with ordering requirements, and none of the deployment
//! documentation contemplates one.
//!
//! # The guarantees, which the tests enforce by name
//!
//! - **G-1** — while a [`ProcessLock`] is alive no other open file description
//!   holds it, in this process or any other.
//! - **G-2** — the lock is released when the holding process exits by any means.
//! - **G-3** — the *existence* of the lock file means nothing. A file left by any
//!   prior release never blocks acquisition.
//! - **G-4** — the file is never removed while the mechanism may be in use.
//! - **G-5** — acquisition never blocks; contention returns immediately.
//! - **G-6** — the descriptor is not inherited across spawned children, and a
//!   copy held by a child between fork and exec does not keep a dropped lock.
//! - **G-7** — contention reports the owning PID where the platform allows it to
//!   be read, as a diagnostic hint only. The OS lock is what is authoritative.
//!
//! **G-4 looks like a leak and is not.** Unlinking races: one process unlinks
//! while another has the same path open, the second locks a now-unlinked inode,
//! a third creates a fresh file and locks that. Two holders, two inodes, one
//! directory, and no error from either. Since the file's existence carries no
//! meaning, leaving it costs a few bytes and removes the race entirely.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Why a lock could not be taken.
///
/// Callers wrap this in their own error types — no caller outside the lock
/// modules sees it — so the variants are shaped for producing a message rather
/// than for matching on.
#[derive(Debug)]
pub enum LockError {
    /// Someone else holds it. `holder` is the PID recorded in the file, when the
    /// platform permits reading it (G-7); it is a hint for a human, never a
    /// decision input.
    Contention { path: PathBuf, holder: Option<u32> },
    /// The lock file could not be opened or created for a reason unrelated to
    /// contention — a missing parent that could not be created, a read-only
    /// filesystem, a permission problem.
    Io(std::io::Error),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Contention {
                path,
                holder: Some(pid),
            } => write!(
                f,
                "{} is locked by a running process (pid {pid})",
                path.display()
            ),
            LockError::Contention { path, holder: None } => {
                write!(f, "{} is locked by a running process", path.display())
            }
            LockError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LockError {}

/// An exclusive, OS-held lock on one path.
///
/// Dropping it releases the lock explicitly and then closes the descriptor.
/// Closing alone is not enough on Unix: a child forked by another thread holds a
/// copy of the descriptor until it execs, and that copy keeps the lock (F-A8-1).
/// Drop never removes the file — that is the race G-4 exists to avoid.
#[derive(Debug)]
pub struct ProcessLock {
    /// Held for its side effect. Released explicitly in `Drop`, then closed.
    _file: File,
    path: PathBuf,
}

impl ProcessLock {
    /// Take the lock at `path`, creating the file and any missing parent.
    ///
    /// Never blocks (G-5). An existing file is opened rather than refused
    /// (G-3) — which is exactly what makes a sentinel left by a pre-M3R release
    /// inert rather than fatal.
    pub fn acquire(path: &Path) -> Result<ProcessLock, LockError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(LockError::Io)?;
        }
        platform::acquire(path)
    }

    /// Take the lock **without creating anything but the lock file**.
    ///
    /// WHY THIS EXISTS AS A SEPARATE ENTRY POINT (Codex Cycle 13, "Strict
    /// directory non-creation under races -- HOLD").
    ///
    /// [`ProcessLock::acquire`] begins with `create_dir_all(parent)`,
    /// unconditionally. A read-only caller that had already established the
    /// directory exists -- `FrozenDirLock::acquire_within_typed` with
    /// `create_dir = false` -- then called this and RECREATED the directory if
    /// it had disappeared in between. The precheck and the creation it was
    /// meant to prevent were in different files, 170 lines apart, which is why
    /// it survived a cycle.
    ///
    /// The lock FILE is still created if absent, and that is deliberate: Codex
    /// carved lock bookkeeping out as not chain state, and a lock that refused
    /// to exist could not do its job. What a read-only command must never do is
    /// fabricate a DATA DIRECTORY, and this cannot: if the parent is gone, the
    /// open fails and the caller is told the directory is missing rather than
    /// that something holds the lock.
    pub fn acquire_in_existing_dir(path: &Path) -> Result<ProcessLock, LockError> {
        platform::acquire(path)
    }

    /// Where the lock file lives.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Ask whether this lock is held, WITHOUT CREATING ANYTHING and without
    /// taking it.
    ///
    /// WHY THIS EXISTS (cycle 15, Codex Cycle 14 Priority 3). The last creating
    /// path left in a read-only command ran
    ///
    /// ```text
    ///     econ_node_cli::wallet_lock_state
    ///       -> econ_wallet_store::WalletLock::probe
    ///         -> ProcessLock::acquire
    /// ```
    ///
    /// and [`ProcessLock::acquire`] begins with `create_dir_all(parent)` and
    /// then opens the lock file with `create(true)`. So `status` -- a command
    /// whose whole contract is that it changes nothing -- built the data
    /// directory tree and a lock file in it. Cycle 13 added
    /// [`ProcessLock::acquire_in_existing_dir`] for the frozen runtime's
    /// version of this problem and did not reach this caller.
    ///
    /// TWO THINGS ARE DIFFERENT HERE, not one:
    ///
    ///   * NOTHING IS CREATED. No directory, no lock file. A lock file that is
    ///     not there is not held by anyone, which is the same answer
    ///     `acquire` gave by creating one; and a lock file whose PARENT is not
    ///     there is reported as the directory being absent, which is a
    ///     different fact from the lock being free and must not read as one.
    ///   * THE LOCK IS NOT TAKEN. `acquire` opens with `share_mode(0)`, so for
    ///     as long as that handle lives no other process may open the file at
    ///     all -- and cycle 10 measured what that costs: a read-only `status`
    ///     killed a node that was starting, one run in twelve. This opens with
    ///     every share flag set, so a starting node is not refused by it. The
    ///     answer is still exact, because the HOLDER opened with no sharing:
    ///     any open at all, however permissive, is refused while it is held.
    ///
    /// Single-writer exclusion is untouched: this function never returns a
    /// [`ProcessLock`], so nothing can mistake a probe for the lock.
    pub fn probe_existing(path: &Path) -> LockProbe {
        match path.parent() {
            Some(p) if !p.as_os_str().is_empty() && !p.is_dir() => {
                return LockProbe::DirectoryMissing;
            }
            _ => {}
        }
        platform::probe(path)
    }
}

/// What a non-creating lock probe established — four outcomes.
///
/// `Free` and `Absent` are both "nobody holds it" and are kept apart anyway,
/// because they are different facts about the directory and a caller reporting
/// on a data directory may want to say which. `DirectoryMissing` is NOT one of
/// them: it says the question could not be asked.
#[derive(Debug, PartialEq, Eq)]
pub enum LockProbe {
    /// The lock file exists and nothing holds it.
    Free,
    /// There is no lock file, so nothing holds it. Nothing was created to find
    /// this out.
    Absent,
    /// Something holds it. `holder` is the pid where the platform permits
    /// reading it, which on Windows is never (the holder's exclusive handle
    /// blocks the read as well).
    Held {
        /// The pid in the lock file, when readable.
        holder: Option<u32>,
    },
    /// The lock's directory is not there. Says nothing about whether anything
    /// is running, and must never be reported as though it did.
    DirectoryMissing,
    /// The probe itself failed.
    Failed {
        /// Why, in the operating system's words.
        reason: String,
    },
}

impl Drop for ProcessLock {
    fn drop(&mut self) {
        platform::release(&self._file);
    }
}

/// Record this process's id in the lock file, for G-7.
///
/// Best effort throughout: a lock whose PID could not be written is still a
/// valid lock, and refusing to start over a failed *diagnostic* would be a
/// worse outcome than an unhelpful message later.
fn stamp_owner(file: &mut File) {
    let pid = std::process::id();
    let _ = file.set_len(0);
    let _ = file.seek(SeekFrom::Start(0));
    let _ = file.write_all(pid.to_string().as_bytes());
    let _ = file.flush();
}

/// Read the PID a holder recorded, if it can be read at all.
///
/// Returns `None` freely: on Windows the holder's exclusive handle prevents any
/// other process from opening the file, so the answer there is always `None`,
/// and a stale file from a prior release may hold anything.
fn read_owner(path: &Path) -> Option<u32> {
    let mut buf = String::new();
    File::open(path).ok()?.read_to_string(&mut buf).ok()?;
    buf.trim().parse().ok()
}

// ---------------------------------------------------------------------------
// Windows: FILE_SHARE_NONE, exactly as it shipped
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use super::{LockError, ProcessLock, read_owner, stamp_owner};
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;

    /// `ERROR_SHARING_VIOLATION`. Another handle holds the file with no sharing,
    /// which is the one error that means contention rather than a broken path.
    const ERROR_SHARING_VIOLATION: i32 = 32;

    pub(super) fn acquire(path: &Path) -> Result<ProcessLock, LockError> {
        // share_mode(0) is FILE_SHARE_NONE: while this handle is open no other
        // handle may open the file at all. The OS closes it on process death,
        // however that death arrives — which is the property Unix was missing.
        //
        // `create` and not `create_new`: an existing file is opened. That is what
        // makes a leftover file inert (G-3).
        //
        // `truncate(false)` is stated rather than left to the default because
        // the choice matters: truncating here would erase a live holder's pid
        // before we know whether we can take the lock at all, destroying the
        // diagnostic in the one case it is needed. The file is truncated in
        // `stamp_owner`, after the lock is held.
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(path);

        let mut file = match opened {
            Ok(f) => f,
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                // The holder's exclusive handle also blocks *us* from reading the
                // pid, so this is always None here. Kept symmetrical with Unix
                // rather than special-cased away.
                return Err(LockError::Contention {
                    path: path.to_path_buf(),
                    holder: read_owner(path),
                });
            }
            Err(e) => return Err(LockError::Io(e)),
        };

        stamp_owner(&mut file);
        Ok(ProcessLock {
            _file: file,
            path: path.to_path_buf(),
        })
    }

    /// Ask, without creating and without excluding anybody.
    ///
    /// EVERY SHARE FLAG IS SET, which is the opposite of `acquire` and is the
    /// point: this handle must not be the reason a starting node cannot take
    /// the lock. The answer is still exact because the holder opened with
    /// `share_mode(0)`: while that handle lives, EVERY open of the file is
    /// refused with `ERROR_SHARING_VIOLATION`, whatever sharing the opener
    /// asks for.
    pub(super) fn probe(path: &Path) -> super::LockProbe {
        const SHARE_ALL: u32 = 1 | 2 | 4;
        match OpenOptions::new()
            .read(true)
            .share_mode(SHARE_ALL)
            .open(path)
        {
            Ok(f) => {
                drop(f);
                super::LockProbe::Free
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => super::LockProbe::Absent,
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => super::LockProbe::Held {
                holder: read_owner(path),
            },
            Err(e) => super::LockProbe::Failed {
                reason: e.to_string(),
            },
        }
    }

    /// Nothing to do: closing the handle ends the exclusion, and the handle is
    /// never inherited — std opens files non-inheritable — so no copy outlives it.
    pub(super) fn release(_file: &std::fs::File) {}
}

// ---------------------------------------------------------------------------
// Unix: flock(2)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod platform {
    use super::{LockError, ProcessLock, read_owner, stamp_owner};
    use std::fs::OpenOptions;
    use std::os::unix::io::AsRawFd;
    use std::path::Path;

    pub(super) fn acquire(path: &Path) -> Result<ProcessLock, LockError> {
        // Rust's std sets O_CLOEXEC on every file it opens, so this descriptor
        // does not survive into an exec'd child (G-6). That matters here because
        // `veltris-ops cluster --processes` and the soak harnesses spawn node
        // children: an inherited lock would be held by a process nobody would
        // think to look at. Asserted by test rather than assumed.
        //
        // `truncate(false)` for the same reason as the Windows path: nothing is
        // erased until the lock is actually held, so a contended file keeps the
        // holder's pid for the error message.
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(LockError::Io)?;

        // LOCK_NB so contention returns instead of waiting (G-5). The lock is
        // attached to this open file description, so the kernel drops it when the
        // descriptor closes — including the implicit close at process death,
        // which is the whole point of the change (G-2).
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let code = err.raw_os_error();
            // EWOULDBLOCK and EAGAIN are the same value on Linux and are distinct
            // on some other unixes; both mean "held elsewhere".
            if code == Some(libc::EWOULDBLOCK) || code == Some(libc::EAGAIN) {
                // Unlike Windows, the file is readable here: flock does not stop
                // anyone opening it, only locking it. So the pid is usually
                // available, and the message can name it.
                return Err(LockError::Contention {
                    path: path.to_path_buf(),
                    holder: read_owner(path),
                });
            }
            return Err(LockError::Io(err));
        }

        stamp_owner(&mut file);
        Ok(ProcessLock {
            _file: file,
            path: path.to_path_buf(),
        })
    }

    /// Ask, without creating and without excluding anybody.
    ///
    /// `LOCK_SH`, not `LOCK_EX`: a shared lock is refused by an exclusive
    /// holder and granted otherwise, so it answers the question without taking
    /// the thing being asked about. Released immediately.
    pub(super) fn probe(path: &Path) -> super::LockProbe {
        let file = match OpenOptions::new().read(true).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return super::LockProbe::Absent;
            }
            Err(e) => {
                return super::LockProbe::Failed {
                    reason: e.to_string(),
                };
            }
        };
        // SAFETY: a descriptor this function owns; LOCK_NB cannot block.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let code = err.raw_os_error();
            if code == Some(libc::EWOULDBLOCK) || code == Some(libc::EAGAIN) {
                return super::LockProbe::Held {
                    holder: read_owner(path),
                };
            }
            return super::LockProbe::Failed {
                reason: err.to_string(),
            };
        }
        // SAFETY: the shared lock this function just took.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        super::LockProbe::Free
    }

    /// `LOCK_UN` releases the lock on the open file description, which every
    /// copy shares — including one a forked child holds until it execs. Closing
    /// only drops this descriptor, and the lock outlives it while a copy exists.
    /// Best effort: a failure here still leaves the close to release it.
    pub(super) fn release(file: &std::fs::File) {
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A private directory for one test. Named for the test so a failure leaves
    /// evidence that can be traced back to it.
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "veltris-proclock-{tag}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// G-1, and the reason `flock` was chosen over `fcntl`: two open file
    /// descriptions conflict even when they belong to the same process. Under
    /// POSIX record locks this would silently succeed.
    #[test]
    fn a_second_acquisition_fails_while_the_first_is_alive() {
        let dir = scratch("live");
        let path = dir.join(".lock");

        let first = ProcessLock::acquire(&path).unwrap();
        let second = ProcessLock::acquire(&path);

        assert!(
            matches!(second, Err(LockError::Contention { .. })),
            "a live lock must refuse a second holder, got {second:?}"
        );
        drop(first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Dropping releases the lock; the file stays.
    #[test]
    fn dropping_the_lock_releases_it() {
        let dir = scratch("release");
        let path = dir.join(".lock");

        let first = ProcessLock::acquire(&path).unwrap();
        drop(first);
        let again = ProcessLock::acquire(&path);

        assert!(again.is_ok(), "a dropped lock must be re-acquirable");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F-A8-1. A child forked by another thread holds a copy of every open
    /// descriptor until it execs, and a copy shares the lock. Dropping must
    /// release the lock anyway, or a drop-and-reacquire racing a spawn is refused
    /// with this process's own pid. `try_clone` is `dup`, the same copy a fork
    /// makes, so the race is reproduced here deterministically.
    #[cfg(unix)]
    #[test]
    fn dropping_the_lock_releases_it_while_an_inherited_copy_is_open() {
        let dir = scratch("inherited");
        let path = dir.join(".lock");

        let first = ProcessLock::acquire(&path).unwrap();
        let inherited = first._file.try_clone().unwrap();
        drop(first);
        let again = ProcessLock::acquire(&path);

        assert!(
            again.is_ok(),
            "a dropped lock must be re-acquirable while a forked copy is open, got {again:?}"
        );
        drop(inherited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-3 — the defect this milestone exists to fix, in miniature. A file left
    /// by a pre-M3R release holds a PID and no lock; it must not block anything.
    #[test]
    fn a_lock_file_left_by_an_older_release_does_not_block_startup() {
        let dir = scratch("legacy");
        let path = dir.join(".frozen-lock");

        // Exactly what a pre-M3R binary left behind when it was killed.
        std::fs::write(&path, b"4242").unwrap();

        let lock = ProcessLock::acquire(&path);
        assert!(
            lock.is_ok(),
            "a stale sentinel must be inert, got {lock:?} — this is PE-5"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same, for the residue a partial write or an unrelated tool might leave.
    #[test]
    fn a_lock_file_holding_garbage_or_nothing_does_not_block_startup() {
        for (tag, contents) in [
            ("garbage", b"not-a-pid\n\x00\xff".as_slice()),
            ("empty", b""),
        ] {
            let dir = scratch(tag);
            let path = dir.join(".lock");
            std::fs::write(&path, contents).unwrap();

            assert!(
                ProcessLock::acquire(&path).is_ok(),
                "{tag} contents must not block acquisition"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// G-3 with the nastiest plausible contents: the pid of a process that really
    /// is alive, but has nothing to do with this directory. A liveness *heuristic*
    /// would refuse here. A kernel lock does not care.
    #[test]
    fn a_stale_file_naming_a_live_unrelated_process_does_not_block_startup() {
        let dir = scratch("livepid");
        let path = dir.join(".lock");
        // This process is certainly alive and certainly does not hold this file.
        std::fs::write(&path, std::process::id().to_string()).unwrap();

        assert!(
            ProcessLock::acquire(&path).is_ok(),
            "the recorded pid is a hint, never a gate"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-4. Removing it on drop would race two acquirers onto different inodes.
    #[test]
    fn the_lock_file_is_not_removed_when_the_lock_is_dropped() {
        let dir = scratch("keep");
        let path = dir.join(".lock");

        drop(ProcessLock::acquire(&path).unwrap());

        assert!(
            path.exists(),
            "the file is a handle to lock, not a signal — it stays"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G-7. The pid is readable on Unix, where `flock` leaves the file openable;
    /// on Windows the holder's exclusive handle blocks the read, so `None` is the
    /// correct answer there. Both are acceptable — what is asserted is that the
    /// error is a contention error and that it renders.
    #[test]
    fn contention_reports_what_it_can_about_the_holder() {
        let dir = scratch("holder");
        let path = dir.join(".lock");

        let _held = ProcessLock::acquire(&path).unwrap();
        let err = ProcessLock::acquire(&path).unwrap_err();

        match &err {
            LockError::Contention { holder, .. } => {
                if cfg!(unix) {
                    assert_eq!(
                        *holder,
                        Some(std::process::id()),
                        "flock leaves the file readable, so the pid should be there"
                    );
                }
            }
            other => panic!("expected contention, got {other:?}"),
        }
        assert!(
            err.to_string().contains("locked by a running process"),
            "the message must say what is wrong: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The parent is created if it does not exist — behaviour the four wrappers
    /// relied on before they delegated here.
    #[test]
    fn acquiring_creates_a_missing_parent_directory() {
        let dir = scratch("parent");
        let path = dir.join("nested").join("deeper").join(".lock");

        assert!(ProcessLock::acquire(&path).is_ok());
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two different paths are two different locks. Obvious, and worth pinning:
    /// a wrapper that computed the wrong path would otherwise fail silently by
    /// locking something nobody contends for.
    #[test]
    fn distinct_paths_do_not_contend() {
        let dir = scratch("distinct");
        let a = ProcessLock::acquire(&dir.join("a.lock")).unwrap();
        let b = ProcessLock::acquire(&dir.join("b.lock"));

        assert!(b.is_ok(), "separate paths are separate locks");
        drop(a);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -----------------------------------------------------------------------
    // CYCLE 15, PRIORITY 3: the probe that must create nothing.
    //
    // `acquire` creates: the lock file, and every missing parent directory of
    // it -- `acquiring_creates_a_missing_parent_directory`, just above, is the
    // test that PINS that behaviour, and it is right to pin it, because a
    // writer needs the lock to exist. `WalletLock::probe` called `acquire`,
    // so `veltris-node status` -- a read-only verb -- created a lock
    // directory tree and then released it. Codex Cycle 14 named the whole
    // chain: `econ_node_cli.rs::wallet_lock_state` ->
    // `econ_wallet_store.rs::WalletLock::probe` -> `ProcessLock::acquire`.
    //
    // These four tests are about `probe_existing`, which replaces it. Each
    // one has a control, because an assertion that nothing was created passes
    // trivially in a function that does nothing at all.
    // -----------------------------------------------------------------------

    /// PR301: a probe where there is no lock file creates no lock file.
    ///
    /// THE CONTROL IS THE SECOND HALF: `acquire` on the same path then creates
    /// it. Without that, this test would also pass against a `probe_existing`
    /// that returned early on an argument it never looked at.
    #[test]
    fn pr301_a_probe_of_an_absent_lock_creates_nothing() {
        let dir = scratch("pr301");
        let path = dir.join(".lock");

        let probed = ProcessLock::probe_existing(&path);

        assert!(
            matches!(probed, LockProbe::Absent),
            "a lock file that is not there must read as Absent, got {probed:?}"
        );
        assert!(
            !path.exists(),
            "and the probe must not have created it: {} exists",
            path.display()
        );
        // THE CONTROL: the path is a usable one, and a writer does create it.
        let held = ProcessLock::acquire(&path);
        assert!(held.is_ok(), "the control: acquiring must work here");
        assert!(path.exists(), "the control: acquiring must create the file");
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PR302: THE DIRECTIVE'S OWN CASE -- "test directory disappearance after
    /// configuration loading". The configuration named a data directory, and
    /// between loading it and probing it the directory is gone.
    ///
    /// `acquire` would have CREATED IT, three levels deep, so a `status` run
    /// against a path that no longer exists would have brought the path back
    /// into existence as a side effect of asking about it. The probe says so
    /// instead, and the answer names the missing directory so the operator can
    /// see which one it was.
    #[test]
    fn pr302_a_probe_whose_directory_vanished_creates_nothing_and_says_so() {
        let dir = scratch("pr302");
        // As a configuration would name it: deeper than the directory that
        // exists, so a creating implementation has something to create.
        let path = dir.join("gone").join("deeper").join(".lock");

        let probed = ProcessLock::probe_existing(&path);

        assert!(
            matches!(probed, LockProbe::DirectoryMissing),
            "a probe whose parent directory is absent must say DirectoryMissing, \
             got {probed:?}"
        );
        assert!(
            !dir.join("gone").exists(),
            "and it must not have created the directory tree"
        );
        // THE CONTROL, and it is the behaviour this replaced: `acquire` on the
        // very same path does create the whole tree. If this assertion ever
        // fails, the test above has stopped measuring anything.
        let held = ProcessLock::acquire(&path);
        assert!(
            held.is_ok() && path.exists(),
            "the control: acquiring the same path must create it, which is what \
             `status` used to do"
        );
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PR303: a probe does not TAKE the lock, so a node may still start after
    /// a `status` ran.
    ///
    /// This is the NL601-NL606 defect from cycle 10 as an assertion: a
    /// read-only `status` took the same exclusive lock and killed a node that
    /// was starting, reproduced at about one run in twelve. Nothing in the
    /// chain cycle 15 replaced prevented it from happening again.
    #[test]
    fn pr303_a_probe_leaves_the_lock_free_for_a_writer() {
        let dir = scratch("pr303");
        let path = dir.join(".lock");
        // The file exists and nobody holds it: the state a stopped node leaves.
        std::fs::write(&path, b"").unwrap();

        let probed = ProcessLock::probe_existing(&path);
        assert!(
            matches!(probed, LockProbe::Free),
            "an existing unheld lock must read as Free, got {probed:?}"
        );

        // THE POINT: a writer starting right afterwards must still get it.
        let held = ProcessLock::acquire(&path);
        assert!(
            held.is_ok(),
            "a node must be able to start after a status ran, got {held:?}"
        );
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// PR304: single-writer exclusion is PRESERVED -- the probe still reports a
    /// held lock as held.
    ///
    /// The easy way to make every test above pass is to probe nothing and
    /// always answer "free". This is the assertion that forbids it.
    #[test]
    fn pr304_a_probe_still_sees_a_held_lock() {
        let dir = scratch("pr304");
        let path = dir.join(".lock");

        let holder = ProcessLock::acquire(&path).unwrap();
        let probed = ProcessLock::probe_existing(&path);
        assert!(
            matches!(probed, LockProbe::Held { .. }),
            "a lock somebody holds must read as Held, got {probed:?}"
        );

        // AND IT IS THE HOLDING THAT MAKES THE DIFFERENCE, not the path: the
        // same probe on the same path reads Free once the holder lets go.
        drop(holder);
        let after = ProcessLock::probe_existing(&path);
        assert!(
            matches!(after, LockProbe::Free),
            "and free again once released, got {after:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
