//! Handle-relative file operations, through the native API.
//!
//! WHY THIS MODULE EXISTS
//! ======================
//!
//! Win32 has no way to open or rename a file *relative to a directory
//! handle*. `SetFileInformationByHandle` with `FILE_RENAME_INFO` looks as if
//! it does -- the structure has a `RootDirectory` field -- and it refuses a
//! non-NULL one with ERROR_INVALID_PARAMETER (87). That was MEASURED in cycle
//! 13, not assumed: the first handle-bound rename passed a directory handle
//! there and every commit failed with code 87.
//!
//! So cycle 13 bound the *source* of a rename to a handle and left the
//! *destination* as a path, with the parent directory held open without
//! `FILE_SHARE_DELETE` as a lease. Codex's cycle-13 review accepted the source
//! half and held the destination half:
//!
//! > The destination is still resolved by pathname. `open_dir_for_rename`
//! > follows reparse points and holds the resolved immediate directory without
//! > delete sharing, but does not establish that the destination path
//! > continues to resolve to that directory.
//!
//! A lease on the immediate parent does not stop an ANCESTOR changing, and the
//! destination path is re-resolved through every ancestor at rename time. The
//! review's instruction was explicit: use an API appropriate for handle-bound
//! operations, and do not substitute another check-then-use pathname check.
//!
//! `NtSetInformationFile` and `NtCreateFile` take a `RootDirectory`. With one,
//! the destination is a directory handle plus a single leaf name and there is
//! no path resolution left to redirect -- not an ancestor, not a junction, not
//! a race. That is a different kind of fix from a better check: there is
//! nothing left to check.
//!
//! HOW THE ENTRY POINTS ARE REACHED
//! ================================
//!
//! By `GetProcAddress` on the already-loaded `ntdll.dll`, not by linking
//! `ntdll.lib`. Two reasons, and the second is the one that decided it:
//!
//!   * ntdll is mapped into every Windows process before any of this code
//!     runs, so the lookup cannot fail for want of a library being present;
//!   * linking would add a Windows SDK import library to an OFFLINE, LOCKED
//!     build whose contents this project cannot verify from inside itself. A
//!     missing symbol here is an error this code can report. A missing import
//!     library is a build that does not happen.
//!
//! WHAT IS DELIBERATELY NOT HERE
//! =============================
//!
//! No NT-namespace path parsing. Every call in this module is relative to a
//! directory handle with a single leaf name, which is the only form this
//! project needs and the only form that gives the guarantee above. A caller
//! that wants to open `a/b/c` opens `a`, then `b`, then `c`.

#![cfg(windows)]

use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::sync::OnceLock;

type Handle = *mut c_void;
type NtStatus = i32;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: Handle,
    object_name: *mut UnicodeString,
    attributes: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status_or_pointer: usize,
    information: usize,
}

/// `OBJ_CASE_INSENSITIVE`. Windows file names are case-insensitive and the
/// native API does not assume it; omitting this would make `Wallet.vwlt` and
/// `wallet.vwlt` different objects, which is not how any other part of this
/// program behaves.
const OBJ_CASE_INSENSITIVE: u32 = 0x0000_0040;

/// `CreateDisposition` values. `FILE_CREATE` refuses an existing name, which
/// is what `create_in_with_descriptor` needs; there is deliberately no
/// `FILE_OPEN_IF` here, because every caller in this project either creates a
/// new object or opens one it expects to exist.
const FILE_OPEN: u32 = 1;
const FILE_CREATE: u32 = 2;

/// `CreateOptions` values.
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
const FILE_NON_DIRECTORY_FILE: u32 = 0x0000_0040;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Access rights. `SYNCHRONIZE` is required by
/// `FILE_SYNCHRONOUS_IO_NONALERT`, which is what makes the returned handle
/// usable with ordinary blocking reads and writes -- and therefore with
/// `std::fs::File`.
const SYNCHRONIZE: u32 = 0x0010_0000;
const DELETE: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const FILE_GENERIC_READ: u32 = 0x8000_0000 | 0x0001 | 0x0080 | SYNCHRONIZE;
const FILE_GENERIC_WRITE: u32 = 0x4000_0000 | 0x0002 | 0x0010 | 0x0100 | SYNCHRONIZE;
const FILE_LIST_DIRECTORY: u32 = 0x0001;
const FILE_TRAVERSE: u32 = 0x0020;
/// ADDED 2026-12-03 cycle 15, so that the one directory opener is a superset
/// of both openers it replaces -- see [`open_dir`].
const FILE_READ_EA: u32 = 0x0008;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;

/// `ShareAccess`.
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
/// Shared so that a staged file can rename or delete ITSELF through its own
/// handle while that handle is still open. Confidentiality here comes from the
/// descriptor, never from a share mode: a share mode only restricts processes
/// that already got past the access-control list.
const FILE_SHARE_DELETE: u32 = 0x0000_0004;

/// `FileInformationClass` values.
const FILE_RENAME_INFORMATION: u32 = 10;
const FILE_DISPOSITION_INFORMATION: u32 = 13;

/// `FILE_ATTRIBUTE_NORMAL`.
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

/// `FILE_ATTRIBUTE_DIRECTORY` and `FILE_ATTRIBUTE_REPARSE_POINT`, so that an
/// entry returned by [`entries_in`] can be classified from the record the
/// kernel has ALREADY filled in, rather than by opening it a second time by
/// name to ask what it is. The second look is the thing this module exists to
/// remove: between the look and the use, the name can mean something else.
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// `STATUS_NO_MORE_FILES`: the ordinary end of a directory walk, and what an
/// EMPTY directory returns on the very first call.
///
/// It is a warning status, so as an `i32` it is NEGATIVE. Any `status < 0`
/// error test must therefore come after this one, never before it, or an
/// empty queue reads as a failure to list it.
const STATUS_NO_MORE_FILES: NtStatus = 0x8000_0006u32 as i32;

/// `FILE_RENAME_INFORMATION`, AS THE COMPILER LAYS IT OUT.
///
/// WHY THIS TYPE EXISTS (cycle 15, Codex Cycle 14 Priority 1: "rename_in
/// assumes a specific structure layout"). [`rename_in`] built its buffer from
/// three hand-written offsets -- 8, 16 and 20 -- with a comment deriving them
/// from the published declaration. The comment was right, and a comment is not
/// a mechanism: nothing checked it, and a wrong offset here writes a handle
/// where the kernel reads a length, which is how a rename installs a file
/// somewhere nobody asked for.
///
/// The offsets below are now `offset_of!` on this declaration, so the layout
/// is the ABI the compiler is using rather than the one the author believed.
/// The static assertion that follows pins them to the published values, so a
/// toolchain that disagrees is a BUILD failure and not a runtime surprise.
///
/// `file_name` is declared as one unit and deliberately overrun: the kernel
/// reads `file_name_length` bytes from that offset, and the buffer passed is
/// sized for them. The structure itself is never instantiated.
#[repr(C)]
struct RenameInformation {
    replace_if_exists: u8,
    root_directory: Handle,
    file_name_length: u32,
    file_name: [u16; 1],
}

const AT_REPLACE: usize = std::mem::offset_of!(RenameInformation, replace_if_exists);
const AT_ROOT: usize = std::mem::offset_of!(RenameInformation, root_directory);
const AT_LEN: usize = std::mem::offset_of!(RenameInformation, file_name_length);
const AT_NAME: usize = std::mem::offset_of!(RenameInformation, file_name);

/// The published x64 layout. A mismatch is a compile error, here, rather than
/// a misplaced handle at run time.
#[cfg(target_arch = "x86_64")]
const _: () = {
    assert!(AT_REPLACE == 0, "ReplaceIfExists is the first byte");
    assert!(AT_ROOT == 8, "RootDirectory follows seven bytes of padding");
    assert!(AT_LEN == 16, "FileNameLength follows the handle");
    assert!(AT_NAME == 20, "FileName follows the length, unpadded");
    assert!(
        std::mem::size_of::<Handle>() == 8,
        "a handle is eight bytes on this target"
    );
    // The documented buffer length is the STRUCTURE SIZE plus the name, and
    // it is strictly larger than the offset of the name. Cycle 16 passed the
    // smaller figure; this pins the gap so it cannot silently return.
    assert!(
        std::mem::size_of::<RenameInformation>() == 24,
        "FILE_RENAME_INFORMATION is 24 bytes on this target"
    );
    assert!(
        std::mem::size_of::<RenameInformation>() > AT_NAME,
        "the documented length exceeds the name offset, so the short form was short"
    );
};

type NtCreateFileFn = unsafe extern "system" fn(
    *mut Handle,
    u32,
    *mut ObjectAttributes,
    *mut IoStatusBlock,
    *mut i64,
    u32,
    u32,
    u32,
    u32,
    *mut c_void,
    u32,
) -> NtStatus;

type NtSetInformationFileFn =
    unsafe extern "system" fn(Handle, *mut IoStatusBlock, *const c_void, u32, u32) -> NtStatus;

type RtlNtStatusToDosErrorFn = unsafe extern "system" fn(NtStatus) -> u32;

/// `NtQueryDirectoryFile`, in its documented eleven-argument form.
///
/// ADDED 2026-12-04 cycle 17, Codex Cycle 16: "enumeration, journal
/// operations, publication, and cleanup still use paths or reopen the
/// directory by path". There is no handle-relative directory listing in
/// `std`: `fs::read_dir` takes a PATH. This is the call that reads a
/// directory's entries out of a handle the caller has already verified.
///
/// Three of the arguments are used: the directory handle, the buffer, and the
/// restart flag. `Event`, `ApcRoutine` and `ApcContext` are null because the
/// handles this module produces are SYNCHRONOUS -- `CreateFileW` without
/// `FILE_FLAG_OVERLAPPED` opens with `FILE_SYNCHRONOUS_IO_NONALERT` -- so the
/// call blocks and the returned status is the final one. `FileName` is null
/// because the whole directory is wanted, never a filtered subset: a filter
/// evaluated by the kernel would be one more place for a name to be
/// interpreted.
type NtQueryDirectoryFileFn = unsafe extern "system" fn(
    Handle,
    Handle,
    *const c_void,
    *const c_void,
    *mut IoStatusBlock,
    *mut c_void,
    u32,
    u32,
    u8,
    *const UnicodeString,
    u8,
) -> NtStatus;

struct Nt {
    create_file: NtCreateFileFn,
    set_information_file: NtSetInformationFileFn,
    status_to_dos_error: RtlNtStatusToDosErrorFn,
    query_directory_file: NtQueryDirectoryFileFn,
}

// SAFETY: every field is a function pointer into ntdll, which is mapped for
// the life of the process and never unloaded.
unsafe impl Send for Nt {}
unsafe impl Sync for Nt {}

static NT: OnceLock<Option<Nt>> = OnceLock::new();

fn nt() -> io::Result<&'static Nt> {
    let slot = NT.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let name: Vec<u16> = OsStr::new("ntdll.dll")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: a NUL-terminated wide module name. `GetModuleHandleW` does
        // not load anything and does not change the module's reference count;
        // ntdll is already mapped.
        let module = unsafe { GetModuleHandleW(name.as_ptr()) };
        if module.is_null() {
            return None;
        }
        let proc = |sym: &[u8]| -> Option<*const c_void> {
            // SAFETY: `sym` is a NUL-terminated ASCII name and `module` is a
            // live module handle.
            let p = unsafe { GetProcAddress(module, sym.as_ptr()) };
            p.map(|f| f as *const c_void)
        };
        let create = proc(b"NtCreateFile\0")?;
        let set = proc(b"NtSetInformationFile\0")?;
        let to_dos = proc(b"RtlNtStatusToDosError\0")?;
        let query_dir = proc(b"NtQueryDirectoryFile\0")?;
        // SAFETY: the symbols are ntdll's documented entry points and the
        // signatures above are their documented ones.
        Some(Nt {
            create_file: unsafe { std::mem::transmute::<*const c_void, NtCreateFileFn>(create) },
            set_information_file: unsafe {
                std::mem::transmute::<*const c_void, NtSetInformationFileFn>(set)
            },
            status_to_dos_error: unsafe {
                std::mem::transmute::<*const c_void, RtlNtStatusToDosErrorFn>(to_dos)
            },
            query_directory_file: unsafe {
                std::mem::transmute::<*const c_void, NtQueryDirectoryFileFn>(query_dir)
            },
        })
    });
    slot.as_ref().ok_or_else(|| {
        io::Error::other(
            "ntdll does not export NtCreateFile, NtSetInformationFile, \
             RtlNtStatusToDosError and NtQueryDirectoryFile, so no file operation on this \
             host can be bound to a directory handle",
        )
    })
}

/// An NT status as the `io::Error` the rest of this program speaks.
///
/// Through `RtlNtStatusToDosError`, so that a caller comparing against
/// `ErrorKind::AlreadyExists` or `NotFound` sees what it would have seen from
/// a Win32 call. A status with no DOS equivalent keeps its own number, clearly
/// labelled, rather than being flattened into a generic failure.
fn status_error(nt: &Nt, status: NtStatus, what: &str) -> io::Error {
    // SAFETY: a plain integer-to-integer mapping with no pointer arguments.
    let dos = unsafe { (nt.status_to_dos_error)(status) };
    if dos == 0 || dos == 317 {
        return io::Error::other(format!("{what} failed with NT status {status:#010x}"));
    }
    // THE KIND IS KEPT AND THE STATUS IS NO LONGER THROWN AWAY (cycle 15).
    //
    // WHY THIS CHANGED, and it is the first requirement of the cycle-15
    // directive rather than a tidy-up. Codex reproduced
    // `commit_keeping_handle` failing with
    //
    //     Os { code: 6, kind: Uncategorized, message: "The handle is invalid." }
    //
    // and that is ALL anybody had. Thirteen NT statuses map to Win32 6 on this
    // host -- measured, see `evidence/60-ntroot` -- so the report named a
    // bounded set of causes and no member of it. Three of the thirteen are
    // plausible for a file operation (STATUS_INVALID_HANDLE 0xc0000008,
    // STATUS_OBJECT_TYPE_MISMATCH 0xc0000024, STATUS_FILE_CLOSED 0xc0000128)
    // and they mean three different things: a handle that is not in this
    // process's table, a handle on the wrong kind of object, and a handle whose
    // file object is already gone. A diagnosis cannot be made from "6".
    //
    // `from_raw_os_error` was what discarded it: it builds an `Os` error whose
    // message is the OS's own sentence and has nowhere to put the status. So
    // the DOS code is used ONLY to derive the `ErrorKind` -- which callers
    // compare against `AlreadyExists` and `NotFound` and must keep seeing --
    // and the message carries the operation, the status and the code. No
    // caller in this crate reads `raw_os_error()` off a `win_nt` result;
    // that was checked before this was changed.
    io::Error::new(
        io::Error::from_raw_os_error(dos as i32).kind(),
        format!("{what} failed with NT status {status:#010x} (Win32 error {dos})"),
    )
}

/// The wide units of a single path component, refusing anything that is not
/// one.
///
/// A separator or a NUL here would turn a handle-relative name back into a
/// path -- which is the whole thing this module exists to avoid -- so both are
/// refused rather than escaped. `.` and `..` are refused for the same reason:
/// they are instructions to the resolver, not names.
fn one_component(leaf: &OsStr) -> io::Result<Vec<u16>> {
    let units: Vec<u16> = leaf.encode_wide().collect();
    if units.is_empty() {
        return Err(io::Error::other("an empty name cannot be resolved"));
    }
    let text = OsString::from_wide(&units);
    let shown = text.to_string_lossy().into_owned();
    for u in &units {
        if *u == 0 {
            return Err(io::Error::other(format!(
                "the name {shown:?} contains a NUL, which would truncate what the kernel \
                 sees while the length field still said otherwise"
            )));
        }
        if *u == u16::from(b'/') || *u == u16::from(b'\\') {
            return Err(io::Error::other(format!(
                "the name {shown:?} contains a path separator, so it is not a single \
                 component and would be resolved rather than looked up"
            )));
        }
        // A COLON NAMES A STREAM, NOT A FILE (cycle 15, Codex Cycle 14
        // Priority 1: "one_component needs stricter stream-name validation").
        //
        // `wallet.vwlt:hidden` is a different object from `wallet.vwlt` that
        // lives INSIDE it: an alternate data stream. The kernel resolves it
        // happily, `FILE_NON_DIRECTORY_FILE` does not object to it, and
        // `GetFileInformationByHandle` reports the containing file's
        // attributes -- so every check this module makes would have been
        // answered about the wrong object. `wallet.vwlt::$DATA` is the same
        // file by another name, which is worse: a destination check made about
        // one spelling says nothing about a write made through the other.
        //
        // No name this project uses contains a colon, so it is refused rather
        // than interpreted.
        if *u == u16::from(b':') {
            return Err(io::Error::other(format!(
                "the name {shown:?} contains a colon, which names a data stream inside a \
                 file rather than a file -- so a check made about the file would not be \
                 about what was opened"
            )));
        }
        // WILDCARDS ARE MATCHED, NOT LOOKED UP. The native API treats `*`, `?`
        // and the three DOS_* equivalents as patterns in a directory
        // enumeration; nothing here enumerates, but a name that could be read
        // as a pattern is not a name this module should be passing on.
        if matches!(*u, 0x2A | 0x3F | 0x22 | 0x3C | 0x3E) {
            return Err(io::Error::other(format!(
                "the name {shown:?} contains a character the native API reads as a \
                 wildcard, so it names a set of files rather than one"
            )));
        }
        // A CONTROL CHARACTER cannot appear in a name this project writes and
        // is the kind of thing that survives one layer of logging and not the
        // next, so a refusal is cheaper than a name nobody can read back.
        if *u < 0x20 {
            return Err(io::Error::other(format!(
                "the name {shown:?} contains a control character"
            )));
        }
    }
    if shown == "." || shown == ".." {
        return Err(io::Error::other(format!(
            "{shown:?} is a resolver instruction, not a name"
        )));
    }
    // A TRAILING DOT OR SPACE IS A NAME WIN32 CANNOT REACH. The native API
    // keeps them; the Win32 layer strips them. So `wallet.vwlt ` created here
    // would be a SECOND object that `std::fs` could never open or delete, and
    // every pathname-based check elsewhere in this crate would be looking at
    // the other one. Refused for the same reason as the colon: two spellings,
    // one check.
    if shown.ends_with('.') || shown.ends_with(' ') {
        return Err(io::Error::other(format!(
            "the name {shown:?} ends in a dot or a space, which the native API keeps and \
             the Win32 layer strips -- so it would name an object the rest of this program \
             could not address"
        )));
    }
    Ok(units)
}

/// Open the directory `dir` for use as the root of handle-relative operations.
///
/// `FILE_SHARE_DELETE` is omitted, as it was in cycle 13's
/// `open_dir_for_rename`, so this handle is also a lease: while it is held the
/// directory itself cannot be deleted or renamed. That is no longer what makes
/// the operations safe -- the `RootDirectory` binding does -- but it keeps the
/// directory from disappearing underneath a sequence of them, which turns a
/// confusing mid-operation failure into an up-front one.
///
/// CYCLE 15: A LINK AT THIS NAME IS NO LONGER FOLLOWED BLINDLY, and in the
/// ordinary case the path is now resolved ONCE instead of twice.
///
/// Cycle 14's text, kept here because it was the defence this function offered
/// and it is the one Codex rejected:
///
/// > Reparse points are FOLLOWED here, deliberately and for the same reason as
/// > before: a participant whose data directory legitimately sits behind a
/// > junction is a supported setup. Following a link ONCE, at open time, is
/// > not the finding; re-resolving a path through it at every step was.
///
/// The first half is still true and the second half was the error. "Following
/// a link once" is only harmless if the link is one the operator made. A
/// junction somebody else can plant at this name sends every handle-relative
/// operation that follows -- all of them correctly bound to this handle -- to
/// a directory of that person's choosing, and the binding faithfully keeps
/// them all there. The root is the one object in the chain whose identity
/// nothing else establishes.
///
/// So the open now happens with `FILE_FLAG_OPEN_REPARSE_POINT`, which opens
/// the named object ITSELF rather than whatever it points at:
///
/// * An ordinary directory is not a reparse point, so that handle IS the
///   directory and it is returned as it stands. This is the normal case, and
///   note what it removes: the old code resolved the path once here and the
///   verifier then resolved it again to read its permissions. There was never
///   a guarantee those two resolutions reached the same object. Now there is
///   one resolution and one handle.
/// * A link is opened, and its OWNER is read from that same handle. A link
///   this account owns is the operator's own arrangement and is followed, with
///   a second open -- the data directory behind a junction stays supported. A
///   link owned by anyone else is REFUSED, and nothing further is attempted.
///
/// What this does NOT establish: an ANCESTOR of `dir` may still be swapped,
/// because resolving `dir` means resolving its ancestors and no handle exists
/// yet to bind them to. That residual is bounded by the owner and grant checks
/// the callers make on the handle this returns, and it is stated here rather
/// than left for a reviewer to find.
///
/// CYCLE 15: THIS IS NOW THE ONLY OPENER FOR AN NT ROOT DIRECTORY, AND IT IS
/// NOT OFFERED AS THE FIX FOR ERROR 6.
///
/// Cycle 14 wrote this function for exactly this job and then left
/// `fs_atomic::open_root` -- the handle every handle-relative install step
/// resolves against -- calling cycle 13's `win_private::open_dir_for_rename`,
/// whose access is `FILE_GENERIC_READ`. Neither mask was a superset of the
/// other: that one carried `FILE_READ_EA` and `FILE_READ_ATTRIBUTES` and no
/// `FILE_TRAVERSE`; this one the reverse. So the mask is now the union, and
/// there is one opener.
///
/// WHAT WAS MEASURED, SO THAT THIS IS NOT MISREAD AS A DIAGNOSIS. The obvious
/// story -- a missing `FILE_TRAVERSE` on the root handle, invisible on a token
/// that holds `SeChangeNotifyPrivilege` and fatal on one that does not -- was
/// tested directly in `evidence/60-ntroot` across all four combinations of
/// (old mask, new mask) x (privilege enabled, disabled). Every one of the eight
/// operations succeeded. `FILE_TRAVERSE` is NOT required for a relative
/// `NtCreateFile` or for `FileRenameInformation` on this host, and that
/// hypothesis is retracted. This consolidation stands on its own: a handle
/// used as an NT `RootDirectory` should be opened by the module that defines
/// NT `RootDirectory` operations, and one mask has fewer failure modes than
/// two. It is not evidence about error 6 and nothing here claims it is.
pub(crate) fn open_dir(dir: &Path) -> io::Result<File> {
    // THE NAMED OBJECT, not what it points at.
    let named = open_dir_handle(dir, true)?;
    if !is_reparse_point(&named)? {
        return Ok(named);
    }
    // A link. Whose?
    let user = crate::win_private::current_user().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "{} is a link, and this process's own account could not be read to decide \
                 whether to follow it: {e}",
                dir.display()
            ),
        )
    })?;
    let seen = crate::win_private::observe_dir_from_handle(&named, &user).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "{} is a link, and its owner could not be read from the handle on the link \
                 itself, so there is no way to tell whether following it is safe: {e}",
                dir.display()
            ),
        )
    })?;
    if !seen.owner_is_caller {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is a link owned by another account, so following it would let that \
                 account choose which directory every wallet file operation is bound to. \
                 It was NOT followed and nothing was read or written. If this link is \
                 yours, take ownership of it; otherwise point the data directory at a real \
                 directory you own.",
                dir.display()
            ),
        ));
    }
    drop(named);
    // The operator's own link: followed, once, with the ordinary open.
    open_dir_handle(dir, false)
}

/// Open `dir` as a directory handle. With `as_named`, the named object itself
/// is opened even when it is a link; without it, the link is followed.
fn open_dir_handle(dir: &Path, as_named: bool) -> io::Result<File> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING,
    };
    let wide: Vec<u16> = OsStr::new(dir)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let flags = if as_named {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    } else {
        FILE_FLAG_BACKUP_SEMANTICS
    };
    // SAFETY: a NUL-terminated wide path. `FILE_FLAG_BACKUP_SEMANTICS` is what
    // makes `CreateFileW` willing to open a directory at all.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            // `READ_CONTROL` IS WHAT MAKES ONE HANDLE ENOUGH. Without it the
            // caller can read files through this handle but cannot ask it who
            // owns the directory -- and would have to open the directory a
            // second time, by path, to find out. That second lookup is the
            // thing this module exists to remove.
            FILE_LIST_DIRECTORY
                | FILE_TRAVERSE
                | FILE_READ_EA
                | FILE_READ_ATTRIBUTES
                | SYNCHRONIZE
                | READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::new(
            io::Error::last_os_error().kind(),
            format!(
                "{} could not be opened as a directory to bind file operations to: {}",
                dir.display(),
                io::Error::last_os_error()
            ),
        ));
    }
    // SAFETY: a handle this call opened; `File` owns and closes it.
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// What a relative open is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Open {
    /// Open an existing file for reading. A reparse point at the name is
    /// REFUSED -- see [`open_in`].
    ExistingRead,
    /// Open an existing file in order to delete it. A reparse point at the name
    /// is PERMITTED, and the deletion removes the link itself.
    ExistingForDelete,
}

/// Open `leaf` **inside** the directory `dir` refers to.
///
/// The name is resolved by the kernel against the directory handle, so no
/// component of the path that reached `dir` is consulted. A `leaf` that is not
/// a single component is refused by [`one_component`] rather than resolved.
///
/// `FILE_NON_DIRECTORY_FILE` and `FILE_OPEN_REPARSE_POINT` are always set: a
/// directory or a link at a name where this program expects a file is a
/// refusal, not something to follow. That is the "junction and reparse-point
/// substitution" half of the finding, and it is enforced by the kernel here
/// rather than by a `symlink_metadata` call that precedes the open.
pub(crate) fn open_in(dir: &File, leaf: &OsStr, how: Open) -> io::Result<File> {
    let (access, disposition) = match how {
        Open::ExistingRead => (FILE_GENERIC_READ, FILE_OPEN),
        // `READ_CONTROL` ADDED 2026-12-03 cycle 15. A caller that is about to
        // remove a pre-existing object has to be able to ask whose it is
        // THROUGH THE HANDLE IT WILL DELETE -- see `fs_atomic::create_temp_in`.
        // Asking by path afterwards would be a second lookup, which is the
        // thing this module exists to remove.
        // `FILE_READ_ATTRIBUTES` ADDED 2026-12-04 cycle 18, for the same
        // reason `READ_CONTROL` was added in cycle 15. `Queue::drop_aged`
        // deletes on the strength of an AGE, and the cycle-17 review asked
        // that it verify the opened object's identity and age before
        // disposal. It cannot do that unless the handle it is about to delete
        // through is the handle it read the age from.
        Open::ExistingForDelete => (
            DELETE | READ_CONTROL | SYNCHRONIZE | FILE_READ_ATTRIBUTES,
            FILE_OPEN,
        ),
    };
    let f = nt_create(dir, leaf, access, disposition, std::ptr::null_mut())?;
    // AND THE REPARSE POINT IS REFUSED RATHER THAN HELD (cycle 15, Codex Cycle
    // 14 Priority 1: "open_in does not consistently refuse unsafe reparse
    // targets").
    //
    // `FILE_OPEN_REPARSE_POINT` means the kernel does not FOLLOW a link at this
    // name -- it hands back a handle on the link itself. That stops the
    // substitution, and it is not the same as refusing it: the caller then has
    // a handle whose bytes are not the bytes of any file, whose attributes are
    // the link's, and which every later check in this module would answer
    // questions about as though it were an ordinary file. Something was PUT
    // there, and a read is not the operation for it.
    //
    // THE ASYMMETRY IS DELIBERATE. `ExistingForDelete` permits one, because
    // removing a planted link is exactly the right thing to do with it and
    // `FILE_OPEN_REPARSE_POINT` is what makes the removal take the link and
    // never its target. Refusing there would leave the link in place for ever.
    if how == Open::ExistingRead && is_reparse_point(&f)? {
        return Err(io::Error::other(format!(
            "{leaf:?} is a reparse point (a junction or a symbolic link), not a file, so \
             it was refused rather than read: what it names can be changed by whoever \
             controls the link"
        )));
    }
    Ok(f)
}

/// Does `f` refer to a reparse point? Read from the handle, so it is a fact
/// about the object that was opened and not about a name that could be
/// resolved again.
fn is_reparse_point(f: &File) -> io::Result<bool> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: a live handle this function borrows, and a correctly sized
    // out-structure.
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::new(
            io::Error::last_os_error().kind(),
            format!(
                "the attributes of an object opened inside a directory could not be read, \
                 so whether it is a reparse point is not established: {}",
                io::Error::last_os_error()
            ),
        ));
    }
    Ok(info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

/// Create `leaf` inside `dir` carrying `security_descriptor`, refusing an
/// existing name.
///
/// WHY A DESCRIPTOR AT CREATION AND NOT AFTERWARDS. A file created and *then*
/// narrowed is readable by whoever its directory admits for the window in
/// between, and a wallet's bytes are written into that window. Cycle 10
/// established this for the Win32 path by passing the descriptor to
/// `CreateFileW`; `ObjectAttributes` carries one for the same reason, so the
/// handle-relative creation keeps the property rather than trading it for the
/// binding.
///
/// # Safety
///
/// `security_descriptor` must be null or a valid, initialised
/// `SECURITY_DESCRIPTOR` whose access-control list outlives this call.
pub(crate) unsafe fn create_in_with_descriptor(
    dir: &File,
    leaf: &OsStr,
    security_descriptor: *mut c_void,
) -> io::Result<File> {
    // `DELETE` and `WRITE_DAC` for the same reasons cycle 10 and cycle 12
    // established on the Win32 path: DELETE is what lets the staged file
    // rename and remove ITSELF through its own handle, and WRITE_DAC is what
    // lets the installed wallet narrow and re-confirm its own access-control
    // list without being reopened by name. Neither grants anyone else
    // anything: the descriptor admits this user alone, who is the owner.
    nt_create(
        dir,
        leaf,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | WRITE_DAC,
        FILE_CREATE,
        security_descriptor,
    )
}

/// The one call every handle-relative open goes through.
fn nt_create(
    dir: &File,
    leaf: &OsStr,
    access: u32,
    disposition: u32,
    security_descriptor: *mut c_void,
) -> io::Result<File> {
    let nt = nt()?;
    let mut units = one_component(leaf)?;
    let bytes = units.len() * std::mem::size_of::<u16>();
    if bytes > u16::MAX as usize {
        return Err(io::Error::other("the name is too long for the native API"));
    }
    let mut name = UnicodeString {
        length: bytes as u16,
        maximum_length: bytes as u16,
        buffer: units.as_mut_ptr(),
    };
    let mut attrs = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: dir.as_raw_handle() as Handle,
        object_name: &mut name,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor,
        security_quality_of_service: std::ptr::null_mut(),
    };
    let mut handle: Handle = std::ptr::null_mut();
    let mut iosb = IoStatusBlock {
        status_or_pointer: 0,
        information: 0,
    };
    // SAFETY: `attrs` names a single component whose buffer outlives the call,
    // `handle` and `iosb` are out-parameters this frame owns, the descriptor is
    // the caller's responsibility (see the `unsafe` entry point above), and the
    // two null pointers are the documented "no allocation size, no extended
    // attributes".
    let status = unsafe {
        (nt.create_file)(
            &mut handle,
            access,
            &mut attrs,
            &mut iosb,
            std::ptr::null_mut(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            disposition,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
            0,
        )
    };
    if status < 0 {
        return Err(status_error(
            nt,
            status,
            &format!(
                "opening {leaf:?} in a directory (root directory handle {:#x}, access                  {access:#x}, disposition {disposition}, descriptor {})",
                dir.as_raw_handle() as usize,
                if security_descriptor.is_null() {
                    "none"
                } else {
                    "owner-only"
                }
            ),
        ));
    }
    // SAFETY: a handle the call above opened; `File` owns and closes it.
    Ok(unsafe { File::from_raw_handle(handle as std::os::windows::raw::HANDLE) })
}

/// Rename the object `file` refers to so that it becomes `leaf` **in the
/// directory that object is already in**.
///
/// THERE IS NO DESTINATION DIRECTORY PARAMETER, AND THAT IS THE CYCLE-16
/// CORRECTION. Until now this function took a `dir` handle and passed it as
/// `RootDirectory`. Codex reproduced what that cost, independently and twice:
///
/// ```text
/// renaming to "wallet.vwlt" in a directory (source handle 0x150, root
/// directory handle 0x128, 42 bytes of FILE_RENAME_INFORMATION for a 22-byte
/// name, replace_existing true) failed with NT status 0xc0000008
/// (Win32 error 6)
/// ```
///
/// `0xC0000008` is `STATUS_INVALID_HANDLE`. The reviewer then ran a native
/// control on ordinary disposable files in the same environment and measured
/// the rooted and unrooted forms side by side. Padding the structure did not
/// help the rooted form; changing ONLY `RootDirectory` to null did:
///
/// | same-directory operation      | non-null root        | null root, simple leaf |
/// |-------------------------------|----------------------|------------------------|
/// | replace existing destination  | `0xC0000008`, old kept | success              |
/// | no-replace, destination exists| `0xC0000008`, old kept | `0xC0000035` collision |
/// | no-replace, destination absent| `0xC0000008`, absent   | success              |
///
/// WHY REMOVING THE PARAMETER IS SAFE. With `RootDirectory` null and a
/// FileName that is a **simple name**, the kernel resolves that name against
/// the directory the source file object was opened through. That directory is
/// not an argument, so no caller can name a destination directory, correctly
/// or otherwise; there is no directory handle left for an attacker to
/// substitute; and no path is resolved, so there is still no ancestor to swap
/// and no junction to insert. The property cycle 14 bought by passing a handle
/// is kept, not given back. The old signature could be called with a `dir`
/// that was NOT the source's directory and the kernel would have obeyed; this
/// one has no such argument.
///
/// WHAT CONFINES THE RENAME TO THAT DIRECTORY IS [`one_component`], AND NOT
/// THE NULL ROOT. This was measured rather than assumed, and the first draft
/// of this comment had it wrong. W128 issues this same call with the name
/// check removed and records what the kernel does with three spellings of
/// "somewhere else":
///
/// | name, with a null root            | kernel          |
/// |-----------------------------------|-----------------|
/// | a subdirectory-relative name      | `0xC0000033`    |
/// | a DOS absolute path, `C:\...`     | `0xC0000033`    |
/// | an NT namespace path, `\??\C:\...`| **OBEYED**      |
///
/// `0xC0000033` is `STATUS_OBJECT_NAME_INVALID`. The third form SUCCEEDS and
/// installs the file in an unrelated directory. So the null root refuses two
/// spellings and obeys the third, and the guard that actually confines this
/// rename is the name check in front of it.
///
/// [`one_component`] refuses anything that is not a single name: a separator
/// -- which every one of the three forms above contains -- a NUL, a colon (so
/// no alternate data stream), a wildcard, a control character, `.`, `..`, and
/// a trailing dot or space. W125 asserts the refusals against the shipped
/// entry point and W128 asserts that the kernel would otherwise have obeyed
/// the third one, so neither half of this argument rests on the other.
///
/// There is deliberately NO fallback to a pathname rename if this fails, and
/// NO retry: a status that arrives here is reported with the status in it.
pub(crate) fn rename_in_own_dir(
    file: &File,
    leaf: &OsStr,
    replace_existing: bool,
) -> io::Result<()> {
    let units = one_component(leaf)?;
    rename_units_in_own_dir(file, &units, leaf, replace_existing)
}

/// The same rename **without** [`one_component`] in front of it, for tests
/// only.
///
/// WHY THIS EXISTS: TO SHOW THAT THE VALIDATION IS LOAD-BEARING. W125 asserts
/// that a name like `elsewhere\taken.bin` is refused. That assertion is only
/// worth making if the kernel would otherwise have OBEYED it -- if
/// `NtSetInformationFile` refused subdirectory-relative names by itself, the
/// check would be decoration and the test would pass with the check removed.
/// W128 calls this function to measure which of those is true.
///
/// `#[cfg(test)]` and not a feature: cycle 12 found an experimental ingress
/// reachable in the SHIPPED client because it was gated on a Cargo feature
/// that the release was in fact built with. A `cfg(test)` item is not compiled
/// into any binary this project ships, and W129 measures that rather than
/// assuming it.
#[cfg(test)]
pub(crate) fn rename_in_own_dir_unvalidated(
    file: &File,
    name: &OsStr,
    replace_existing: bool,
) -> io::Result<()> {
    let units: Vec<u16> = name.encode_wide().collect();
    rename_units_in_own_dir(file, &units, name, replace_existing)
}

/// Issue `FileRenameInformation` with a null `RootDirectory` for an
/// already-decided name. The validation belongs to the caller.
fn rename_units_in_own_dir(
    file: &File,
    units: &[u16],
    leaf: &OsStr,
    replace_existing: bool,
) -> io::Result<()> {
    let nt = nt()?;
    let name_bytes = units.len() * std::mem::size_of::<u16>();
    // THE OFFSETS COME FROM [`RenameInformation`], not from this comment.
    //
    // THE LENGTH IS THE DOCUMENTED ONE (cycle 17, Codex Cycle 16). Cycle 16
    // passed `AT_NAME + name_bytes` -- the offset of the trailing name plus
    // the name -- which is FOUR BYTES SHORT of what Microsoft documents for
    // this buffer: the size of the structure plus the filename bytes. The
    // runtime the reviewer tested accepted the short form, and so does this
    // one; "the kernel accepted it" is not the same fact as "the contract
    // allows it", and this project has been bitten before by relying on
    // observed behaviour where a documented minimum exists.
    //
    // Over-sizing is safe in the direction that matters: the kernel takes
    // the name length from `FileNameLength`, not from this figure, so the
    // four extra zero bytes are never read as name. Under-sizing is the
    // direction with no guarantee at all.
    //
    // https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information
    let size = std::mem::size_of::<RenameInformation>() + name_bytes;
    // EIGHT-BYTE ALIGNED, NOT JUST BIG ENOUGH (cycle 16). `vec![0u8; size]`
    // has alignment ONE. The kernel reads a 64-bit `RootDirectory` at offset 8
    // and a 32-bit length at 16 out of this buffer, and the reviewer asked for
    // a "correctly sized and aligned" one. Backing it with `u64` gives the
    // structure the alignment its declaration has; the slack is zeroed, and
    // the length passed is the real one, so the kernel never reads the pad.
    let mut words = vec![0u64; size.div_ceil(std::mem::size_of::<u64>())];
    let buf: &mut [u8] = unsafe {
        std::slice::from_raw_parts_mut(
            words.as_mut_ptr() as *mut u8,
            words.len() * std::mem::size_of::<u64>(),
        )
    };
    buf[AT_REPLACE] = u8::from(replace_existing);
    // ROOT DIRECTORY IS NULL, AND THE ZEROED BUFFER ALREADY SAYS SO. Written
    // out rather than left implied, because the whole correction is this field.
    buf[AT_ROOT..AT_ROOT + std::mem::size_of::<usize>()].copy_from_slice(&0usize.to_ne_bytes());
    buf[AT_LEN..AT_LEN + 4].copy_from_slice(&(name_bytes as u32).to_ne_bytes());
    for (k, unit) in units.iter().enumerate() {
        let at = AT_NAME + k * std::mem::size_of::<u16>();
        buf[at..at + 2].copy_from_slice(&unit.to_ne_bytes());
    }
    let mut iosb = IoStatusBlock {
        status_or_pointer: 0,
        information: 0,
    };
    // SAFETY: `buf` is a FILE_RENAME_INFORMATION whose trailing name is
    // `name_bytes` long and entirely inside it, and `size` is the number of
    // bytes of it the kernel is told to read, which is no more than its
    // length. The buffer outlives the call.
    let status = unsafe {
        (nt.set_information_file)(
            file.as_raw_handle() as Handle,
            &mut iosb,
            buf.as_ptr() as *const c_void,
            size as u32,
            FILE_RENAME_INFORMATION,
        )
    };
    if status < 0 {
        // THE RAW NTSTATUS IS PRESERVED (cycle 15, kept). It is what turned
        // "Win32 error 6" from a dead end into `STATUS_INVALID_HANDLE` and
        // then into this correction. There is only ONE handle in this call
        // now, so a handle status can only be about the source.
        return Err(status_error(
            nt,
            status,
            &format!(
                "renaming to {leaf:?} within the directory the source file is already in \
                 (source handle {:#x}, root directory NULL, {} bytes of \
                 FILE_RENAME_INFORMATION for a {}-byte name, replace_existing {})",
                file.as_raw_handle() as usize,
                size,
                name_bytes,
                replace_existing
            ),
        ));
    }
    Ok(())
}

/// Mark the object `file` refers to for deletion, by handle.
pub(crate) fn delete_by_handle(file: &File) -> io::Result<()> {
    let nt = nt()?;
    // FILE_DISPOSITION_INFORMATION is a single BOOLEAN.
    let delete: u8 = 1;
    let mut iosb = IoStatusBlock {
        status_or_pointer: 0,
        information: 0,
    };
    // SAFETY: a one-byte structure and its true length.
    let status = unsafe {
        (nt.set_information_file)(
            file.as_raw_handle() as Handle,
            &mut iosb,
            &delete as *const u8 as *const c_void,
            1,
            FILE_DISPOSITION_INFORMATION,
        )
    };
    if status < 0 {
        return Err(status_error(
            nt,
            status,
            &format!(
                "deleting a file through its handle (handle {:#x})",
                file.as_raw_handle() as usize
            ),
        ));
    }
    Ok(())
}

// `split(path) -> (dir handle, leaf)` STOOD HERE AND IS GONE (cycle 16).
//
// It opened the parent of a path and handed back a handle plus the final
// component -- the convenience that let a caller do handle-rooted I/O without
// having to hold a handle. That convenience was the defect. Its last caller
// was `migrate::create_backup_file`, which used it to open the backup's
// directory FRESH at the moment of writing, while the directory that had
// actually been verified was a different, already-closed handle. The
// destination is now opened once and carried (`migrate::open_destination_dir`
// and `BackupPlan::prepare`), so there is nothing left for this to serve.
//
// DELETED RATHER THAN LEFT UNUSED, for the reason cycle 15 learned from
// `remove_in`: an unreachable function with a helpful name, and a doc comment
// saying it is the convenience every caller wants, is precisely what the next
// person reaches for -- and reaching for it reintroduces the second lookup.
//
// `leaf_of`, its only other user, went with it.

/// `FILE_DIRECTORY_INFORMATION`, AS THE COMPILER LAYS IT OUT.
///
/// Same discipline as [`RenameInformation`]: the offsets below are
/// `offset_of!` on this declaration and pinned by a static assertion, so the
/// layout is the ABI the compiler is using rather than the one the author
/// believed. `file_name` is declared as one unit and deliberately overrun --
/// the kernel writes `file_name_length` bytes there.
#[repr(C)]
struct DirectoryInformation {
    next_entry_offset: u32,
    file_index: u32,
    creation_time: i64,
    last_access_time: i64,
    last_write_time: i64,
    change_time: i64,
    end_of_file: i64,
    allocation_size: i64,
    file_attributes: u32,
    file_name_length: u32,
    /// `FILE_ID_FULL_DIR_INFORMATION` only. Four bytes, and the compiler
    /// then pads to align the 8-byte `file_id` -- which is why the offsets
    /// below are `offset_of!` and not arithmetic.
    ea_size: u32,
    /// The volume-unique file reference. CYCLE 19, PRIORITY 3: this is the
    /// stable identity the sweep needs. See [`DirEntry::file_id`].
    file_id: i64,
    file_name: [u16; 1],
}

pub(crate) const DIR_NEXT: usize = std::mem::offset_of!(DirectoryInformation, next_entry_offset);
pub(crate) const DIR_WRITE: usize = std::mem::offset_of!(DirectoryInformation, last_write_time);
pub(crate) const DIR_ATTRS: usize = std::mem::offset_of!(DirectoryInformation, file_attributes);
pub(crate) const DIR_NAMELEN: usize = std::mem::offset_of!(DirectoryInformation, file_name_length);
pub(crate) const DIR_FILEID: usize = std::mem::offset_of!(DirectoryInformation, file_id);
pub(crate) const DIR_NAME: usize = std::mem::offset_of!(DirectoryInformation, file_name);

/// The published x64 layout of `FILE_ID_FULL_DIR_INFORMATION`. A mismatch is
/// a compile error rather than a misread directory at run time.
///
/// CYCLE 19 CHANGED THE INFORMATION CLASS, so these constants changed with
/// it. `NextEntryOffset`, `LastWriteTime`, `FileAttributes` and
/// `FileNameLength` sit at the SAME offsets as in
/// `FILE_DIRECTORY_INFORMATION` -- the two structures agree for their first
/// 64 bytes -- and the class adds `EaSize` at 64 and `FileId` at 72, which
/// pushes `FileName` from 64 to 80. Asserting all six is what makes that
/// claim checkable rather than remembered.
#[cfg(target_arch = "x86_64")]
const _: () = {
    assert!(DIR_NEXT == 0, "NextEntryOffset is first");
    assert!(DIR_WRITE == 24, "LastWriteTime is the third of four times");
    assert!(DIR_ATTRS == 56, "FileAttributes follows AllocationSize");
    assert!(DIR_NAMELEN == 60, "FileNameLength follows FileAttributes");
    assert!(DIR_FILEID == 72, "FileId follows EaSize, aligned to eight");
    assert!(DIR_NAME == 80, "FileName follows FileId, unpadded");
};

/// `FileIdFullDirectoryInformation`.
///
/// CYCLE 19, PRIORITY 3. It was `FileDirectoryInformation` (1), whose record
/// carries no identity at all -- which is the whole reason
/// [`crate::econ_node::send::Queue::drop_aged`] could only re-check a name
/// and an age. This class returns the same fields plus `FileId`, in one call,
/// so the object the listing described and the object that is deleted can be
/// proven to be the same one.
const FILE_ID_FULL_DIRECTORY_INFORMATION: u32 = 38;

/// One entry of a directory, read THROUGH ITS HANDLE.
#[derive(Debug)]
pub(crate) struct DirEntry {
    /// The leaf name. Never a path: the kernel returns one component.
    pub(crate) name: OsString,
    /// `FILE_ATTRIBUTE_*`, so a caller can tell a file from a directory and
    /// from a reparse point without a second look by name.
    pub(crate) attributes: u32,
    /// `LastWriteTime`, in the kernel's own units. Used only for ordering, so
    /// it is never converted to a wall clock.
    pub(crate) last_write: i64,
    /// THE OBJECT'S IDENTITY, out of the same record as its name.
    ///
    /// CYCLE 19, PRIORITY 3, for the cycle-18 review's Medium finding: the
    /// sweep "does not compare the opened object's identity with the
    /// enumerated object", so "a different already-old object at that leaf
    /// can pass the age check". A name is not an identity -- between the
    /// listing and the open, the name can come to mean a different object,
    /// and a replacement whose timestamp is already old (a copy that
    /// preserved mtime, for one) satisfies an age check made about something
    /// else entirely.
    ///
    /// `None` MEANS THE VOLUME DID NOT GIVE ONE, which NTFS and ReFS always
    /// do and some filesystems do not. It is never treated as a match: a
    /// caller that needs identity refuses to act rather than acting on a
    /// name. See [`DirEntry::is_same_object_as`].
    pub(crate) file_id: Option<u64>,
}

impl DirEntry {
    pub(crate) fn is_regular_file(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY == 0
            && self.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }

    /// Is `open` the very object this listing entry described?
    ///
    /// CYCLE 19, PRIORITY 3. Both halves must be known and both must agree:
    ///
    ///   * the file reference out of the LISTING record, and
    ///   * the file reference of the OPEN HANDLE, with its volume serial
    ///     checked against `volume` so a reference number from another
    ///     volume cannot coincide its way into a match.
    ///
    /// EVERY UNKNOWN IS A `false`. No identity in the listing, no identity
    /// from the handle, a zero reference (which some filesystems return
    /// instead of failing), a different volume: each answers "not proven to
    /// be the same object", and the one caller there is treats that as a
    /// reason to leave the object alone. The direction matters more than the
    /// mechanism -- this function exists to withhold a deletion, so it must
    /// never return `true` on a guess.
    pub(crate) fn is_same_object_as(&self, open: &File, volume: u32) -> bool {
        let Some(listed) = self.file_id else {
            return false;
        };
        if listed == 0 {
            return false;
        }
        match identity_of(open) {
            Ok((vol, id)) => vol == volume && id != 0 && id == listed,
            Err(_) => false,
        }
    }
}

/// `(volume serial, file reference)` of an open object, by handle.
///
/// `GetFileInformationByHandle` and nothing resolved by name. The two 32-bit
/// halves of `nFileIndex` are the 64-bit reference `FILE_ID_FULL_DIR_INFORMATION`
/// reports as `FileId`, which is what makes the comparison in
/// [`DirEntry::is_same_object_as`] a comparison of like with like.
pub(crate) fn identity_of(f: &File) -> io::Result<(u32, u64)> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: a live handle and a writable, correctly sized output structure.
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle() as Handle, &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    ))
}

/// Every entry in `dir`, read through the DIRECTORY HANDLE and not by name.
///
/// WHY THIS EXISTS (cycle 17, Codex Cycle 16: "enumeration, journal
/// operations, publication, and cleanup still use paths or reopen the
/// directory by path").
///
/// `fs::read_dir` takes a PATH. Holding a verified handle on the queue and
/// then enumerating its NAME gives back most of what the handle was for: the
/// handle is a lease on that directory, so the directory itself cannot be
/// renamed or deleted under it, but an ANCESTOR can still be swapped and the
/// name then resolves somewhere else entirely. Reading the entries out of the
/// handle removes the resolution step, so the bytes come from the object that
/// was verified.
///
/// The ordering key comes back in the SAME call. `ids_of_kind` used to
/// `read_dir` and then `symlink_metadata` every entry by path to sort by
/// modification time -- one more name resolution per entry, each one a fresh
/// chance to be pointed elsewhere. `LastWriteTime` is in the record the
/// kernel already returned.
pub(crate) fn entries_in(dir: &File) -> io::Result<Vec<DirEntry>> {
    let nt = nt()?;
    // 64 KiB holds many hundreds of entries, and the loop below keeps asking
    // until the kernel says there are no more, so a queue larger than one
    // buffer is read correctly rather than silently truncated.
    let mut buf = vec![0u64; 8192];
    let mut out = Vec::new();
    let mut restart = 1u8;
    // THE CEILING ON GROWING THE BUFFER, in 64-bit words: 8 MiB. A record is
    // at most `DIR_NAME` plus a 255-unit name, so 8 MiB is thousands of times
    // more than one record needs; reaching it means the kernel is refusing to
    // make progress for a reason that is not buffer size, and the walk ends
    // as INCOMPLETE rather than looping.
    const MAX_WORDS: usize = 1024 * 1024;
    loop {
        let mut iosb = IoStatusBlock {
            status_or_pointer: 0,
            information: 0,
        };
        // SAFETY: `buf` is writable for the length passed, the handle is a
        // directory opened for `FILE_LIST_DIRECTORY`, and every pointer that
        // is not used is null, as the call documents.
        let status = unsafe {
            (nt.query_directory_file)(
                dir.as_raw_handle() as Handle,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                &mut iosb,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * std::mem::size_of::<u64>()) as u32,
                FILE_ID_FULL_DIRECTORY_INFORMATION,
                0,
                std::ptr::null(),
                restart,
            )
        };
        restart = 0;
        // `STATUS_NO_MORE_FILES` is the ordinary end of the walk, and an empty
        // directory reports it on the FIRST call. It is not an error.
        if status == STATUS_NO_MORE_FILES {
            return Ok(out);
        }
        if status < 0 {
            return Err(status_error(
                nt,
                status,
                "listing the entries of a directory through its own handle",
            ));
        }
        // ONLY THE BYTES THE KERNEL SAYS IT WROTE ARE READ.
        //
        // The cycle-17 review's finding. Every bound below was checked against
        // the 64 KiB ALLOCATION rather than `IO_STATUS_BLOCK.Information`, the
        // count actually returned. A short result therefore let the parser walk
        // on into whatever the buffer held before -- zeroes on the first call,
        // and the PREVIOUS call's records on every one after it, which is the
        // worse case: stale entries that look entirely well-formed.
        let capacity = buf.len() * std::mem::size_of::<u64>();
        let got = iosb.information;
        if got > capacity {
            return Err(io::Error::other(format!(
                "listing a directory returned {got} bytes of records into a buffer of \
                 {capacity}; the count cannot be trusted and nothing was parsed"
            )));
        }
        // A SUCCESS THAT RETURNED NO BYTES IS AN INCOMPLETE WALK, NOT THE END
        // OF ONE.
        //
        // CYCLE 19, PRIORITY 1, for the cycle-18 review's High finding. Cycle
        // 18 wrote `return Ok(out)` here and called it a documented choice
        // that "under-reports rather than invents". It is not a safe choice in
        // this caller, and the reason is what the choice was weighed against:
        // the value feeds `ids_of_kind`, and an under-reported listing is
        // exactly the "a failed scan is not an empty queue" defect that cycle
        // 17 fixed one layer up -- a short list reads as a resolved queue, and
        // recovery is then marked complete with journals still outstanding.
        //
        // `NtQueryDirectoryFile` documents this response: on a call after the
        // first, a success carrying no bytes means NO COMPLETE RECORD FITTED,
        // and the caller is directed to ask again with a larger buffer. The
        // scan position is not advanced, so asking again with `restart = 0`
        // resumes rather than repeats.
        //
        // So: grow and ask again, and if the ceiling is reached, FAIL. ONLY
        // `STATUS_NO_MORE_FILES` ends this walk successfully. That is the
        // directive's words -- "unless an actual end-of-enumeration status is
        // established".
        //
        // NOT OBSERVED ON THIS HOST with a 64 KiB buffer, and the review did
        // not observe it either. It is fixed because the contract permits it,
        // not because it was measured; `decode_dir_records`'s own tests cover
        // the parsing, and `w143` covers this branch through a seam.
        if got == 0 {
            // THE DECISION IS A FUNCTION, so it can be tested without the
            // kernel response that reaches it. See `zero_byte_listing`.
            match zero_byte_listing(buf.len(), MAX_WORDS) {
                ZeroByteListing::Incomplete => {
                    return Err(io::Error::other(format!(
                        "listing a directory through its own handle returned success with \
                         no records into a buffer of {capacity} bytes, which is the \
                         largest this build will ask for; the enumeration is INCOMPLETE \
                         and is reported as an error rather than as an empty or partial \
                         directory"
                    )));
                }
                ZeroByteListing::Grow(words) => {
                    buf = vec![0u64; words];
                    continue;
                }
            }
        }
        // SAFETY: the kernel wrote `got` bytes into `buf`, and `got` has just
        // been checked against the buffer's own size.
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got) };
        decode_dir_records(bytes, &mut out)?;
    }
}

/// WHAT TO DO WHEN A SUCCESSFUL LISTING CALL RETURNS NO RECORDS.
///
/// CYCLE 19, PRIORITY 1. Split out of [`entries_in`] for one reason: the
/// branch it decides cannot be reached from a test on this host. Windows
/// returns this response when no complete record fits the buffer, and a 64 KiB
/// buffer in a directory of ordinary names does not produce it -- neither the
/// cycle-18 review nor this cycle observed it. The DECISION is therefore
/// tested directly (`w143`), and what is NOT claimed is that the kernel
/// behaviour was reproduced.
///
/// Cycle 18 wrote `return Ok(out)` here. That is the branch the review found:
/// "`win_nt.rs::entries_in` treats a successful call with zero returned bytes
/// as completed enumeration."
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ZeroByteListing {
    /// Ask again with this many 64-bit words. The scan position is not
    /// advanced by a zero-byte response, so asking again resumes.
    Grow(usize),
    /// The largest buffer this build will ask for already returned nothing.
    /// The enumeration is INCOMPLETE and must be reported as an error.
    Incomplete,
}

/// Decide between growing the buffer and giving up. Never "complete".
pub(crate) fn zero_byte_listing(words: usize, max_words: usize) -> ZeroByteListing {
    if words >= max_words {
        ZeroByteListing::Incomplete
    } else {
        ZeroByteListing::Grow(words.saturating_mul(2))
    }
}

/// Decode one buffer of `FILE_DIRECTORY_INFORMATION` records.
///
/// SPLIT OUT OF [`entries_in`] IN CYCLE 18 SO IT CAN BE TESTED. The decoding
/// is where the cycle-17 review found the defect, and while it lived inside
/// the enumeration loop the only way to reach it was to own a real directory
/// handle and persuade the kernel to produce a malformed record -- which is
/// to say, there was no way to test it at all. `bytes` is exactly the extent
/// the kernel reported writing; this function trusts its length and nothing
/// else about the contents.
pub(crate) fn decode_dir_records(bytes: &[u8], out: &mut Vec<DirEntry>) -> io::Result<()> {
    let mut at = 0usize;
    loop {
        // A truncated record is refused rather than read past: the kernel
        // does not produce one, and if it ever did, reading on would read
        // whatever the buffer held before.
        if at + DIR_NAME > bytes.len() {
            return Err(io::Error::other(
                "a directory record ran past the bytes the kernel returned",
            ));
        }
        let next = u32::from_ne_bytes(bytes[at + DIR_NEXT..at + DIR_NEXT + 4].try_into().unwrap())
            as usize;
        let name_len = u32::from_ne_bytes(
            bytes[at + DIR_NAMELEN..at + DIR_NAMELEN + 4]
                .try_into()
                .unwrap(),
        ) as usize;
        // A UTF-16 NAME HAS AN EVEN NUMBER OF BYTES. `chunks_exact(2)`
        // silently DROPPED a trailing odd byte, so a malformed length
        // produced a plausible-looking name one character short -- which
        // is how a name could fail to match the one a caller meant.
        if name_len % 2 != 0 {
            return Err(io::Error::other(format!(
                "a directory record gave a name length of {name_len} bytes, which is not \
                 a whole number of UTF-16 units"
            )));
        }
        if at + DIR_NAME + name_len > bytes.len() {
            return Err(io::Error::other(
                "a directory record named more bytes than the kernel returned",
            ));
        }
        let attributes = u32::from_ne_bytes(
            bytes[at + DIR_ATTRS..at + DIR_ATTRS + 4]
                .try_into()
                .unwrap(),
        );
        let last_write = i64::from_ne_bytes(
            bytes[at + DIR_WRITE..at + DIR_WRITE + 8]
                .try_into()
                .unwrap(),
        );
        // THE IDENTITY, out of the same record. Zero is what a filesystem
        // that has no file reference returns, and it is carried as "none"
        // rather than as the number nought, so no caller can compare two
        // unknowns and find them equal.
        let raw_id = i64::from_ne_bytes(
            bytes[at + DIR_FILEID..at + DIR_FILEID + 8]
                .try_into()
                .unwrap(),
        ) as u64;
        let file_id = (raw_id != 0).then_some(raw_id);
        let units: Vec<u16> = bytes[at + DIR_NAME..at + DIR_NAME + name_len]
            .chunks_exact(2)
            .map(|c| u16::from_ne_bytes([c[0], c[1]]))
            .collect();
        let name = OsString::from_wide(&units);
        // `.` and `..` are entries like any other here and are never
        // anything this crate wants.
        if name != "." && name != ".." {
            out.push(DirEntry {
                name,
                attributes,
                last_write,
                file_id,
            });
        }
        if next == 0 {
            break;
        }
        // THE OFFSET MUST ADVANCE PAST THIS RECORD AND STAY INSIDE THE
        // RETURNED BYTES. An offset that pointed back into the record just
        // read would parse overlapping fields; one that pointed outside
        // would parse whatever lay beyond.
        if next < DIR_NAME + name_len {
            return Err(io::Error::other(format!(
                "a directory record's next-entry offset ({next}) does not clear the \
                 record it belongs to ({} bytes)",
                DIR_NAME + name_len
            )));
        }
        if at + next >= bytes.len() {
            return Err(io::Error::other(
                "a directory record pointed at a next entry outside the bytes the \
                 kernel returned",
            ));
        }
        at += next;
    }
    Ok(())
}
