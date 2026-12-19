//! Windows file confidentiality, by construction and then by inspection.
//!
//! WHY THIS MODULE EXISTS, AND WHAT WAS WRONG BEFORE IT.
//!
//! `fs_atomic::create_private` is the one call every sensitive file this
//! client writes goes through: the wallet itself
//! (`econ_wallet_store::create_private_file`), the temporary file behind every
//! atomic wallet write (`fs_atomic::stage`), the plaintext backup that
//! `wallet encrypt` makes, and the plaintext wallet that `wallet decrypt`
//! writes. On Unix it is `OpenOptions::mode(0o600)`.
//!
//! ON WINDOWS IT WAS A PLAIN `create_new`, and `set_mode`/`set_owner` were
//! `Ok(())`. So the file carried exactly the ACL it inherited from its
//! directory and nothing else. Cycle 8 recorded this honestly in
//! `decrypt::file_protection_clause` ("This platform has no file mode bits:
//! the file carries only the permissions it inherits from its directory") and
//! changed the *warning*. Cycle 10 changes the *file*.
//!
//! Cycle 10's first attempt at this was `migrate::unsafe_backup_destination`,
//! which refuses a destination by NAME — UNC, `\Users\Public`,
//! `\ProgramData`, a recycle bin, a cloud-sync root, a reparse point on the
//! path. That is worth keeping, because it refuses before a passphrase is read
//! and it catches the mistakes people actually make. But a name is not a
//! permission: an ordinary-looking directory can grant `Users` full control,
//! and this host has one — `C:\tmp` — which the participant instructions
//! already warn about because it was measured. A check that cannot see a DACL
//! cannot establish confidentiality.
//!
//! WHAT THIS MODULE DOES INSTEAD, in the order it does it:
//!
//!   1. creates the file with an EXPLICIT DACL holding exactly one ACE — this
//!      process's user, full control — with `SE_DACL_PROTECTED` set, so the
//!      parent's inheritable ACEs are not applied;
//!   2. then READS THE SECURITY BACK FROM THE HANDLE IT HOLDS, not from the
//!      path, and refuses unless the owner is this user, a DACL is present,
//!      THE DESCRIPTOR'S CONTROL WORD CARRIES `SE_DACL_PROTECTED`, no ACE is
//!      inherited, and no ACE grants access to anyone else;
//!   3. and on refusal closes and removes the file, so a file that could not
//!      be shown to be private does not exist.
//!
//! Step 2 is what makes this evidence rather than intent. Supplying a DACL at
//! creation is documented to suppress inheritance, but a filesystem that does
//! not support ACLs at all (FAT, exFAT, some network redirectors) will happily
//! create the file and ignore the descriptor. Verifying the handle is the only
//! way to tell those apart, and it fails closed: no DACL, a DACL this code
//! cannot read, or a descriptor whose control word does not come back
//! protected, is a refusal.
//!
//! WHAT STEP 2 MISSED UNTIL 2026-12-02, and it is worth stating because the
//! shape of the mistake recurs. The protected bit was SET at creation and the
//! readback checked `INHERITED_ACE` on each ACE instead -- a different and
//! weaker fact -- while the creation-site comment asserted the bit was what
//! was read back. The checks a reader believes are being made came from the
//! comment, not from the code. Verification is the part of a security change
//! most likely to be wrong, because nothing fails when it is.
//!
//! WHY THE HANDLE AND NOT THE PATH. Re-opening the path to inspect it would
//! inspect whatever is at that name by then, which is a different question
//! from "is the file I just wrote private". This is the same rule as the
//! process-control one: hold the handle, never re-look-up the name.
//!
//! WHAT IT DOES NOT DO. It does not inspect the parent directory, and does
//! not need to: an explicit protected DACL on the file is not weakened by a
//! permissive parent. A permissive parent does still mean another account can
//! DELETE or REPLACE the file (directory `FILE_DELETE_CHILD` / `WRITE_DATA`
//! on a new name), which is an integrity question, not a confidentiality one;
//! `migrate::permissive_parent` and the destination checks remain for that,
//! and the wallet's own atomic-replace path is what defends against it. It
//! also says nothing about copies already taken, or about backup software.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, ACL_SIZE_INFORMATION, AclSizeInformation,
    AddAccessAllowedAceEx, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
    GetLengthSid, GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
    InitializeSecurityDescriptor, IsValidSid, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorControl,
    SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ALL_ACCESS,
    FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
    GetFileInformationByHandle, OPEN_EXISTING, SetFileInformationByHandle,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `SECURITY_DESCRIPTOR_REVISION`. One, since NT, and not re-exported by
/// `windows-sys`; named here rather than spelled `1` at the call site.
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

/// `ACCESS_ALLOWED_ACE_TYPE` and `ACCESS_DENIED_ACE_TYPE`.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;

/// `INHERITED_ACE`: this ACE arrived from the parent rather than being set on
/// the object. Its presence means inheritance was applied, which is exactly
/// what a protected DACL is supposed to prevent.
const INHERITED_ACE: u8 = 0x10;

/// Offset of `SidStart` within an `ACCESS_ALLOWED_ACE`: a 4-byte `ACE_HEADER`
/// then a 4-byte `Mask`. Derived from the type rather than written as 8, so it
/// follows the struct if it ever changes.
const SID_OFFSET: usize = std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>();

/// The smallest possible SID: `Revision`, `SubAuthorityCount` and a 6-byte
/// `IdentifierAuthority`, with no sub-authorities.
const SID_HEADER_BYTES: usize = 8;

/// Does an access-control entry of `ace_size` bytes have room for a trustee
/// SID of `sid_len` bytes at `SidStart`?
///
/// A SEPARATE FUNCTION BECAUSE IT IS THE ONLY PART OF THE ACE WALK A TEST CAN
/// REACH. Windows validates an access-control list when it is applied, so a
/// deliberately malformed one cannot be installed on a file through the Win32
/// API and no fixture can drive `observe` into the out-of-bounds read this
/// bound exists to prevent. Cycle 12's lesson was that a refusal no fixture
/// can reach is one no test can cover; the answer is to make the arithmetic
/// itself reachable, so the predicate is checked directly and the walk is
/// checked for not refusing well-formed lists.
pub(crate) fn ace_admits_sid(ace_size: usize, sid_len: usize) -> bool {
    sid_len >= SID_HEADER_BYTES && ace_size >= SID_OFFSET && ace_size - SID_OFFSET >= sid_len
}

/// How many bytes does the SID whose header starts at `off` occupy, reading
/// only what has been shown to be inside `buf` first?
///
/// `Err` carries why it cannot be read at all. A SID is
/// `Revision: u8`, `SubAuthorityCount: u8`, `IdentifierAuthority: [u8; 6]`,
/// then `SubAuthorityCount` little-endian `u32`s -- so its total length is
/// decidable from two bytes, and those two bytes are the ones this bounds
/// before touching them.
///
/// A SEPARATE PURE FUNCTION FOR THE SAME REASON AS [`ace_admits_sid`]:
/// `current_user` reads a buffer the kernel filled, and no fixture can hand it
/// a malformed token. Codex asked for short and out-of-buffer headers to be
/// covered; this is the part a test can reach, and `current_user` is then
/// checked for agreeing with Windows on a real token.
pub(crate) fn sid_extent(buf: &[u8], off: usize) -> Result<usize, String> {
    // THE HEADER FIRST, BEFORE READING ANY OF IT. `off` may be past the end,
    // and `off + 8` may overflow on a hostile value, so both are checked
    // without arithmetic that can wrap.
    let header_end = off.checked_add(SID_HEADER_BYTES).ok_or_else(|| {
        format!("an offset of {off} bytes plus a SID header does not fit in an address")
    })?;
    if header_end > buf.len() {
        return Err(format!(
            "its {SID_HEADER_BYTES}-byte header needs bytes {off}..{header_end} of a \
             {}-byte buffer",
            buf.len()
        ));
    }
    // Now, and only now, the two bytes that decide the length.
    let sub_authorities = buf[off + 1] as usize;
    if sub_authorities == 0 {
        return Err("it declares no sub-authorities, so it names no account".to_string());
    }
    // 15 is SID_MAX_SUB_AUTHORITIES. A count above it is not a SID Windows
    // would have written, and the multiplication below would still be in
    // range, so this refuses on the structure rather than on arithmetic.
    if sub_authorities > 15 {
        return Err(format!(
            "it declares {sub_authorities} sub-authorities, above the 15 a SID may have"
        ));
    }
    let total = SID_HEADER_BYTES + sub_authorities * 4;
    let end = off.checked_add(total).ok_or_else(|| {
        format!("an offset of {off} bytes plus {total} bytes does not fit in an address")
    })?;
    if end > buf.len() {
        return Err(format!(
            "it declares {sub_authorities} sub-authorities, needing bytes {off}..{end} of a \
             {}-byte buffer",
            buf.len()
        ));
    }
    Ok(total)
}

// ---------------------------------------------------------------------------
// The caller's identity
// ---------------------------------------------------------------------------

/// This process's user SID, as the opaque bytes Win32 wants back.
///
/// Held by value because the token it came from is closed immediately: a `PSID`
/// into a freed buffer is the kind of mistake this returns a `Vec` to avoid.
pub(crate) struct UserSid {
    bytes: Vec<u8>,
}

/// The SID's own bytes, so a test can check `current_user` against the
/// structure its header declares. Test-only: production code compares SIDs
/// through Win32 and never looks at the bytes.
#[cfg(test)]
pub(crate) fn user_sid_bytes(u: &UserSid) -> &[u8] {
    &u.bytes
}

impl UserSid {
    fn as_psid(&self) -> PSID {
        self.bytes.as_ptr() as PSID
    }

    /// `S-1-5-21-...`, for a message. No account-name lookup: that can touch a
    /// domain controller, and this code runs in an offline, Tor-only client.
    fn to_string_sid(psid: PSID) -> String {
        let mut out: *mut u16 = std::ptr::null_mut();
        // SAFETY: `psid` is a valid SID for the lifetime of this call; the
        // buffer the call allocates is freed before returning.
        let ok = unsafe { ConvertSidToStringSidW(psid, &mut out) };
        if ok == 0 || out.is_null() {
            return "(a SID that could not be rendered)".into();
        }
        // SAFETY: `out` is a NUL-terminated wide string from Win32.
        let s = unsafe {
            let mut len = 0usize;
            while *out.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(out, len))
        };
        // SAFETY: freeing exactly the buffer the call above allocated.
        unsafe { LocalFree(out as *mut core::ffi::c_void) };
        s
    }
}

/// Read this process's user SID from its own token.
///
/// THE BUFFER IS `Vec<u64>`, NOT `Vec<u8>`, AND THAT IS THE WHOLE POINT OF THE
/// 2026-12-02 CORRECTION (cycle 12, Codex finding B2).
///
/// It was `vec![0u8; needed]`, read back through `buf.as_ptr() as *const
/// TOKEN_USER`. `TOKEN_USER` is `SID_AND_ATTRIBUTES { Sid: PSID, Attributes:
/// u32 }`; `PSID` is a pointer, so the structure's alignment is 8 on x86-64,
/// and a `Vec<u8>`'s allocation is guaranteed aligned to 1. The read was
/// therefore undefined behaviour that happened to work because the allocator
/// returns generously aligned blocks for buffers this size. Nothing observable
/// went wrong, which is exactly why it survived nine cycles.
///
/// `owner_only_dacl`, thirty lines below, already used `Vec<u32>` for an `ACL`
/// *and documented this same rule*. The rule was known here and applied
/// there. An aligned buffer costs nothing, so the only reason to read an FFI
/// structure out of a byte vector is not having noticed.
pub(crate) fn current_user() -> io::Result<UserSid> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a pseudo-handle for this process and an out-pointer we own.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let closed = |t: HANDLE| {
        // SAFETY: a token handle this function opened.
        unsafe { CloseHandle(t) };
    };
    let mut needed: u32 = 0;
    // SAFETY: the documented two-call size query; a null buffer with length 0
    // is how the required size is asked for.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        let e = io::Error::last_os_error();
        closed(token);
        return Err(e);
    }
    if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
        closed(token);
        return Err(io::Error::other(
            "this process's token reported a user structure smaller than TOKEN_USER",
        ));
    }
    // `u64` elements: alignment 8, which is what `TOKEN_USER` requires. The
    // byte length is rounded up, never down, so the call below is still given
    // at least the size it asked for.
    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    let cap = words * std::mem::size_of::<u64>();
    let mut got: u32 = cap as u32;
    // SAFETY: `buf` is `cap >= needed` bytes, aligned to 8.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            got,
            &mut got,
        )
    };
    closed(token);
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if (got as usize) < std::mem::size_of::<TOKEN_USER>() || (got as usize) > cap {
        return Err(io::Error::other(
            "this process's token user structure did not fit the buffer it asked for",
        ));
    }
    // SAFETY: `buf` is 8-aligned and holds a TOKEN_USER written by the call
    // above, whose `User.Sid` points into the same buffer.
    let psid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    if psid.is_null() {
        return Err(io::Error::other("this process's token has no user SID"));
    }
    // THE BOUNDS CHECK COMES FIRST NOW, AND THAT REORDERING IS THE WHOLE
    // CORRECTION (Codex Cycle 13: "Token SID boundary ordering -- HOLD").
    //
    // `IsValidSid` DEREFERENCES this pointer: it reads the revision byte and
    // the sub-authority count. So validating before bounding means the first
    // read through a pointer outside our buffer has ALREADY HAPPENED by the
    // time anything checks where the pointer points. The previous arrangement
    // argued -- correctly -- that `IsValidSid` must precede `GetLengthSid`,
    // and then put both of them ahead of the bounds check, which is the part
    // that mattered.
    //
    // Codex asked for short and out-of-buffer headers to be covered by tests.
    // A real token cannot produce either, so the arithmetic lives in
    // `sid_extent`, a pure function over bytes, and the tests drive that.
    let base = buf.as_ptr() as usize;
    let sid = psid as usize;
    if sid < base {
        return Err(io::Error::other(
            "this process's token user SID points before the buffer the token filled",
        ));
    }
    // SAFETY: `buf` holds `got` initialised bytes written by the call above,
    // and the remainder of the allocation was zeroed at creation. Read as
    // bytes, which has no alignment requirement.
    let filled = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got as usize) };
    let extent = match sid_extent(filled, sid - base) {
        Ok(n) => n,
        Err(why) => {
            return Err(io::Error::other(format!(
                "this process's token user SID cannot be read: {why}"
            )));
        }
    };
    // ONLY NOW is a dereference in bounds. `IsValidSid` still comes before
    // `GetLengthSid`, for the documented reason: on a malformed SID
    // `GetLengthSid`'s answer is not meaningful.
    // SAFETY: the SID's header and its declared body both lie inside `buf`,
    // established above without dereferencing anything.
    if unsafe { IsValidSid(psid) } == 0 {
        return Err(io::Error::other(
            "this process's token user SID is malformed, so it cannot be used to name an owner",
        ));
    }
    // SAFETY: a SID `IsValidSid` has accepted, inside our buffer.
    let len = unsafe { GetLengthSid(psid) } as usize;
    // AND THE TWO ANSWERS MUST AGREE. `extent` was computed from the bytes;
    // `len` is Windows' own answer. A disagreement means one of the two reads
    // a structure the other does not, and the bytes about to be copied are
    // named by the wrong one of them.
    if len != extent {
        return Err(io::Error::other(format!(
            "this process's token user SID declares {extent} bytes from its own header but \
             GetLengthSid reports {len}"
        )));
    }
    // SAFETY: a valid SID of `extent` bytes inside `buf`, bounds checked
    // before any dereference, copied out before `buf` is dropped.
    let bytes = unsafe { std::slice::from_raw_parts(psid as *const u8, extent) }.to_vec();
    Ok(UserSid { bytes })
}

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

/// Which filesystem object a handle refers to: the volume it is on and its
/// index on that volume.
///
/// WHY THIS TYPE EXISTS. Everything in this module verifies a file through the
/// handle it holds, which is the right rule and the one the module's header
/// states. `fs_atomic`, which uses it, then had to install the file by its
/// NAME, because that is the only thing `rename` takes — so the object
/// verified and the object installed were identified two different ways. See
/// `fs_atomic::Staged`. This is how the two are compared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FileId {
    volume: u32,
    index: u64,
}

/// The identity of the object `file` refers to.
pub(crate) fn identity(file: &File) -> io::Result<FileId> {
    use std::os::windows::io::AsRawHandle;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: a handle we hold and a correctly sized out-structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileId {
        volume: info.dwVolumeSerialNumber,
        index: ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    })
}

/// The path the KERNEL says `file`'s object is at, right now.
///
/// WHY THIS EXISTS (cycle 17, Codex Cycle 16: "`AsNamed` and
/// `decrypt.rs::write_backup` still resolve the destination separately from
/// the earlier policy check").
///
/// Some of what decides whether a destination is acceptable is irreducibly
/// about a NAME -- `published_location` refuses `\Users\Public`, a UNC share,
/// a removable volume -- and a name cannot be read off a handle's
/// access-control list. Until now those checks were applied to the string the
/// operator typed, which says nothing about where a handle opened from that
/// string actually leads: one junction anywhere on the way and the typed path
/// and the opened object are different places.
///
/// `GetFinalPathNameByHandleW` answers for the OBJECT. Every reparse point
/// has already been followed, every `.` and `..` resolved, and the result is
/// the canonical path of the thing the caller is holding -- so a name-based
/// policy applied to it is a policy about the destination rather than about
/// the spelling of it.
///
/// `VOLUME_NAME_DOS` (0) gives the `\?\C:\...` form, which is what
/// `std::fs::canonicalize` also returns on this platform, so the two compare
/// directly.
pub(crate) fn final_path_of(file: &File) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    /// `VOLUME_NAME_DOS` | `FILE_NAME_NORMALIZED`, both zero.
    const DOS_NORMALIZED: u32 = 0;
    let handle = file.as_raw_handle() as HANDLE;
    // ASKED FOR THE LENGTH FIRST. With a zero-length buffer the call returns
    // the number of units required INCLUDING the terminator, and zero only on
    // failure -- so a short buffer can never silently truncate the path a
    // policy is about to be applied to.
    // SAFETY: a handle we hold, and a null buffer of stated length zero,
    // which is the documented way to ask for the required size.
    let needed =
        unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, DOS_NORMALIZED) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u16; needed as usize];
    // SAFETY: `buf` is writable for `needed` units, which is what the call
    // just said it requires.
    let written = unsafe {
        GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, DOS_NORMALIZED)
    };
    if written == 0 {
        return Err(io::Error::last_os_error());
    }
    // A SECOND CALL CAN WANT MORE THAN THE FIRST ONE SAID -- the object can be
    // renamed between them. That is a failure to answer, not a path to
    // truncate.
    if written as usize >= buf.len() {
        return Err(io::Error::other(
            "the path of this object changed while it was being read, so it has not been \
             established where the object is",
        ));
    }
    buf.truncate(written as usize);
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf)))
}

/// The identity of whatever is at `path` **now**, without following a reparse
/// point.
///
/// `FILE_FLAG_OPEN_REPARSE_POINT` deliberately: a junction or symlink
/// substituted at the name is a different object, and the whole purpose of
/// this call is to notice that the name no longer means what it meant. No
/// access is requested beyond the metadata the identity needs, so this cannot
/// disturb the file, and `SHARE_ALL` so it cannot disturb another handle
/// either.
#[allow(dead_code)]
pub(crate) fn identity_of_path(path: &Path) -> io::Result<FileId> {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    // SAFETY: a NUL-terminated wide path; zero desired access asks only for
    // the metadata every opener may read.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a handle this call opened; `File` owns and closes it.
    let probe = unsafe { <File as std::os::windows::io::FromRawHandle>::from_raw_handle(handle) };
    identity(&probe)
}

// ---------------------------------------------------------------------------
// Creation
// ---------------------------------------------------------------------------

/// A DACL granting exactly `user` full control, in a buffer aligned for `ACL`.
///
/// `Vec<u32>` rather than `Vec<u8>`: an `ACL` must be `DWORD`-aligned, and a
/// `Vec<u8>`'s allocation is not guaranteed to be.
fn owner_only_dacl(user: &UserSid) -> io::Result<Vec<u32>> {
    owner_only_dacl_with(user, false)
}

/// The same list, with the entry marked INHERITABLE by the objects inside a
/// directory.
///
/// WHY A DIRECTORY'S ENTRY MUST BE INHERITABLE, found by a failing test rather
/// than by reading (cycle 14). `AddAccessAllowedAce` cannot set inheritance
/// flags, so every list this module built carried a NON-inheritable entry. On
/// a file that is meaningless and harmless. On a directory, combined with
/// `SE_DACL_PROTECTED`, it means the objects inside it inherit NOTHING -- so
/// narrowing an IPC directory that already held files left those files with an
/// EMPTY access-control list, and an empty list grants nobody anything. The
/// owner could no longer read its own reply file: `NtCreateFile` returned
/// STATUS_ACCESS_DENIED, which is how this was found.
///
/// An inherited entry naming only this user is not a weakening -- it is the
/// same grant the file would get from `create_private`, arriving by a
/// different route, and it is strictly better than no list at all.
fn owner_only_dacl_with(user: &UserSid, inheritable: bool) -> io::Result<Vec<u32>> {
    // SAFETY: a valid SID.
    let sid_len = unsafe { GetLengthSid(user.as_psid()) } as usize;
    // One ACCESS_ALLOWED_ACE, whose trailing `SidStart` word is the first 4
    // bytes of the SID -- hence the subtraction, which is the documented way
    // to size a variable-length ACE.
    let bytes = std::mem::size_of::<ACL>() + std::mem::size_of::<ACCESS_ALLOWED_ACE>()
        - std::mem::size_of::<u32>()
        + sid_len;
    let words = bytes.div_ceil(std::mem::size_of::<u32>());
    let mut buf = vec![0u32; words];
    let acl = buf.as_mut_ptr() as *mut ACL;
    // SAFETY: `acl` points at `words * 4` zeroed, DWORD-aligned bytes.
    if unsafe { InitializeAcl(acl, (words * 4) as u32, ACL_REVISION) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE, for a directory. The `Ex`
    // form is the only one that can carry them.
    let flags: u32 = if inheritable { 0x01 | 0x02 } else { 0 };
    // SAFETY: an initialized ACL with room for this ACE, and a valid SID.
    if unsafe { AddAccessAllowedAceEx(acl, ACL_REVISION, flags, FILE_ALL_ACCESS, user.as_psid()) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(buf)
}

/// Create `path`, failing if it exists, so that only this user can read it.
///
/// Verified before it is returned: see [`require_owner_only`]. A file that
/// cannot be shown to be private is removed, and this returns the reason.
/// Build the owner-only protected descriptor and hand it to `f`.
///
/// EXTRACTED 2026-12-02 cycle 14 so that the handle-relative creation
/// ([`create_private_in`]) carries the SAME descriptor as the path-based one
/// rather than a second copy of it. Two constructions of a security descriptor
/// that are meant to be identical are a defect waiting for one of them to be
/// edited.
fn with_owner_only_descriptor<T>(
    user: &UserSid,
    f: impl FnOnce(PSECURITY_DESCRIPTOR) -> io::Result<T>,
) -> io::Result<T> {
    let mut dacl = owner_only_dacl(user)?;
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = &mut sd as *mut SECURITY_DESCRIPTOR as PSECURITY_DESCRIPTOR;
    // SAFETY: a zeroed, correctly sized SECURITY_DESCRIPTOR we own.
    if unsafe { InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an initialized descriptor and an initialized ACL, both locals of
    // this function, which outlive `f`.
    if unsafe { SetSecurityDescriptorDacl(psd, 1, dacl.as_mut_ptr() as *const ACL, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SE_DACL_PROTECTED: see the long note in `create_private`.
    // SAFETY: an initialized descriptor; the mask names the one bit set.
    if unsafe { SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) } == 0 {
        return Err(io::Error::last_os_error());
    }
    f(psd)
}

/// Create `leaf` **inside the directory `dir` refers to**, owner-only and
/// protected, verified from the handle.
///
/// THE DIFFERENCE FROM [`create_private`] IS THE DESTINATION, NOT THE
/// PERMISSIONS. Both create the file with the same protected owner-only
/// descriptor and both read it back. This one resolves the name against a
/// directory HANDLE, so no ancestor of that directory is consulted and nothing
/// can be substituted between the caller establishing where the file should go
/// and the file being created there. Codex's cycle-13 HOLD was that the
/// destination was still a pathname; this is the half of the answer that
/// applies to creation, and `win_nt::rename_in` is the half that applies to
/// installation.
///
/// Cleanup on a failed readback is BY HANDLE. The path-based version has to
/// remove the file by name, which is the lesser of two evils there; here the
/// handle is in scope and naming the file again would reintroduce exactly the
/// lookup this function exists to remove.
pub(crate) fn create_private_in(dir: &File, leaf: &std::ffi::OsStr) -> io::Result<File> {
    let user = current_user()?;
    let file = with_owner_only_descriptor(&user, |psd| {
        // SAFETY: `psd` is an initialized descriptor whose ACL outlives this
        // closure, which is what `create_in_with_descriptor` requires.
        unsafe {
            crate::win_nt::create_in_with_descriptor(dir, leaf, psd as *mut core::ffi::c_void)
        }
    })?;
    if let Err(reason) = require_owner_only(&file, &user) {
        let _ = crate::win_nt::delete_by_handle(&file);
        drop(file);
        return Err(io::Error::other(format!(
            "{leaf:?} was created but could not be shown to be readable only by you, so it \
             was removed: {reason}"
        )));
    }
    Ok(file)
}

pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    let user = current_user()?;
    let mut dacl = owner_only_dacl(&user)?;
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = &mut sd as *mut SECURITY_DESCRIPTOR as PSECURITY_DESCRIPTOR;
    // SAFETY: a zeroed, correctly sized SECURITY_DESCRIPTOR we own.
    if unsafe { InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an initialized descriptor and an initialized ACL that outlives
    // the CreateFileW call below (both are locals of this function).
    if unsafe { SetSecurityDescriptorDacl(psd, 1, dacl.as_mut_ptr() as *const ACL, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SE_DACL_PROTECTED: do not apply the parent's inheritable ACEs, now and
    // whenever inheritance is next propagated onto this directory.
    //
    // THE COMMENT HERE USED TO SAY "it is the bit `require_owner_only` reads
    // back", AND THAT WAS NOT TRUE (Codex finding B1, corrected 2026-12-02).
    // `require_owner_only` read the per-ACE `INHERITED_ACE` flag, which is a
    // different fact: it detects inheritance that has ALREADY been applied,
    // not whether this file is protected from it in future. A file whose
    // control word was silently dropped -- a filesystem or redirector that
    // accepts the descriptor and ignores the bit -- has one ACE and no
    // inherited ones at creation, so it passed every check, and would collect
    // the parent's ACEs the next time anything re-propagated them.
    // `observe` now reads the control word itself.
    // SAFETY: an initialized descriptor; the mask names the one bit set.
    if unsafe { SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: psd,
        bInheritHandle: 0,
    };
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // THE SHARE MODE IS THE ONE `OpenOptions` USES, deliberately.
    //
    // `CreateFileW` defaults to no sharing when passed 0, and the first draft
    // of this function passed 0 — which made every staged wallet write hold
    // its temporary file exclusively, something the plain
    // `OpenOptions::create_new` it replaced never did. A test caught it
    // immediately (sharing violation, error 32) and it would have reached the
    // rename in `Staged::commit`, which opens the file by name while this
    // handle is still alive.
    //
    // Confidentiality here comes from the DACL, not from a share mode: a share
    // mode only restricts processes that get past the DACL, and after this
    // function only this user does. So this matches Rust's own default and
    // changes exactly one thing about the file.
    const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    // SAFETY: a NUL-terminated wide path and a descriptor that outlives the
    // call.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            // `DELETE` IS WHAT LETS THE STAGED FILE RENAME AND REMOVE ITSELF
            // (Codex Cycle 12, "use handle-bound rename and cleanup"). Without
            // it `SetFileInformationByHandle` refuses both `FileRenameInfo` and
            // `FileDispositionInfo` with ERROR_ACCESS_DENIED, and the only way
            // to install or clean up a temporary file is to name it again --
            // which is the window the whole of `fs_atomic::FileId` existed to
            // narrow and could not close. It grants nothing to anyone else: the
            // DACL set above still admits only this user, and a right on a
            // handle this process already owns adds no reachability.
            // `WRITE_DAC` lets the file narrow and re-confirm its OWN
            // access-control list through this handle. Without it the wallet
            // store's post-install confirmation has to reopen the installed
            // wallet by path to get a handle that can call `SetSecurityInfo`
            // -- which is the second lookup Codex objected to, needed only
            // because the first handle could not do the job. It grants no
            // reachability: the DACL set above admits this user alone, and
            // this user is the owner, who may rewrite a DACL regardless.
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE | WRITE_DAC,
            SHARE_ALL,
            &mut sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a file handle this call created and does not use again.
    let file = unsafe { <File as std::os::windows::io::FromRawHandle>::from_raw_handle(handle) };
    if let Err(reason) = require_owner_only(&file, &user) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(io::Error::other(format!(
            "{} was created but could not be shown to be readable only by you, so it was \
             removed: {reason}",
            path.display()
        )));
    }
    Ok(file)
}

// ---------------------------------------------------------------------------
// Acting on an object through its own handle
// ---------------------------------------------------------------------------
//
// WHY THIS SECTION EXISTS. Everything above establishes facts about a file
// through a HANDLE -- its owner, its access-control list, its identity -- and
// until 2026-12-02 everything that then ACTED on that file did so through its
// NAME: `std::fs::rename`, `std::fs::remove_file`, `File::open`. A name is a
// lookup, and a lookup can return a different object than the one that was
// checked. `fs_atomic::FileId` narrowed that gap by comparing identities
// immediately before each use, which turned a silent substitution into a
// refusal; it could not remove the gap, because a comparison and a rename are
// two syscalls.
//
// These three functions remove it for the operations that matter, by naming
// the object the only way that cannot be redirected: the handle already open
// on it. Codex's Cycle 12 re-review asked for exactly this ("use handle-bound
// rename and cleanup within a verified, stable parent"), and the module it
// asked about had already written down why it had not been done -- a reason
// that was two-thirds wrong. `Win32_Storage_FileSystem` was already in the
// feature list, so no new dependency surface is involved, and the access mask
// is one constant. Only the variable-length structure marshalling below was
// real work.

/// Create `path` as a directory only this account may open, protected from
/// inheriting its parent's entries.
///
/// WHY A COMMAND WOULD CREATE A DIRECTORY RATHER THAN WARN ABOUT ONE (Codex
/// Cycle 12: "never relies on a warning for directory integrity"). The wallet's
/// own directory may be permissive -- `C:\tmp` on the reference host is, which
/// is why the participant instructions name it -- and `wallet encrypt` cannot
/// refuse on that ground, because refusing is what leaves the participant on a
/// plaintext wallet. Cycle 12 resolved that by exempting the wallet's own
/// directory and printing a notice. A notice is not a control: it tells the
/// operator about an exposure instead of removing one that can be removed.
///
/// A directory created here does not inherit the permissive parent's entries,
/// so a plaintext backup written inside it is out of reach of the accounts the
/// parent admits, without refusing anything and without asking the operator to
/// act on a warning. The caller must still VERIFY what it got -- see
/// `observe_dir` -- because a filesystem or redirector that accepts the
/// descriptor and ignores it is exactly the failure Cycle 10's `SE_DACL_PROTECTED`
/// readback exists to catch.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    let user = current_user()?;
    let mut dacl = owner_only_dacl_with(&user, true)?;
    let mut sd = SECURITY_DESCRIPTOR::default();
    let psd = &mut sd as *mut SECURITY_DESCRIPTOR as PSECURITY_DESCRIPTOR;
    // SAFETY: a zeroed, correctly sized SECURITY_DESCRIPTOR we own.
    if unsafe { InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an initialized descriptor and an initialized ACL that outlives
    // the call below (both are locals of this function).
    if unsafe { SetSecurityDescriptorDacl(psd, 1, dacl.as_mut_ptr() as *const ACL, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an initialized descriptor; the mask names the one bit set.
    if unsafe { SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: psd,
        bInheritHandle: 0,
    };
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: a NUL-terminated wide path and a descriptor that outlives the
    // call. `CREATE_NEW` semantics: this refuses an existing name, so it never
    // adopts a directory someone else made.
    if unsafe { CreateDirectoryW(wide.as_ptr(), &mut sa) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `DELETE`: rename or remove an object through a handle on it. Not
/// re-exported by `windows-sys` under a name this crate imports, and named
/// here rather than spelled `0x0001_0000` at the call site.
const DELETE: u32 = 0x0001_0000;

/// `WRITE_DAC`: replace an object's access-control list through a handle on it.
const WRITE_DAC: u32 = 0x0004_0000;

/// Hold `dir` open for as long as a file is being staged into it.
///
/// WHAT THIS IS FOR. The install itself cannot be made handle-relative (see
/// [`rename_by_handle`]), so the destination's last two parts are a directory
/// path and a file name. This handle makes the directory part STABLE: the
/// share mode deliberately omits `FILE_SHARE_DELETE`, so while it is held
/// nothing can delete or rename that directory, and the path therefore keeps
/// resolving to the object it resolved to when staging began. It is a lease on
/// the namespace rather than a resolution of it, and it is a narrowing, not a
/// closure -- the file name is still a name.
///
/// `FILE_FLAG_BACKUP_SEMANTICS` is what makes `CreateFileW` willing to open a
/// directory at all. Links are NOT refused here and that is deliberate: a
/// participant whose data directory legitimately sits behind a junction is a
/// supported setup, and refusing it would break working installations to no
/// end. Whether the directory is a safe PLACE for keys is a different
/// question, asked by `observe_dir` and answered by the migration's own
/// guards.
// `open_dir_for_rename` WAS HERE, AND CYCLE 15 REMOVED IT, for the same
// reason as `rename_by_handle` below.
//
// Cycle 14 wrote `win_nt::open_dir` to be the opener for an NT root directory
// and then left `fs_atomic::open_root` -- the handle every handle-relative
// install step resolves against -- calling THIS one. Neither access mask was a
// superset of the other, so which rights a root handle carried depended on
// which of the two a call site happened to use. Cycle 15 made `win_nt::open_dir`
// the only opener, with the union of the two masks, and this function had no
// callers left.
//
// It is deleted rather than kept, because its doc comment ended "Links are NOT
// refused here and that is deliberate", and a reader who found that paragraph
// in a live-looking function would have the wrong answer about what the
// current opener does: `win_nt::open_dir` refuses a link at the named
// directory that this account does not own.
// `rename_by_handle` WAS HERE, AND CYCLE 14 REMOVED IT.
//
// It renamed a handle onto a full destination PATH, because
// `SetFileInformationByHandle` refuses a non-NULL `RootDirectory` with
// ERROR_INVALID_PARAMETER -- measured in cycle 13, and recorded in
// `win_nt`'s header, which is where that measurement now lives. Codex's
// cycle-13 review held the consequence: a lease on the immediate parent
// does not stop an ancestor changing, and the destination path was
// re-resolved through every ancestor at rename time.
//
// `win_nt::rename_in` replaced it: both ends are handles and no path is
// resolved. This function had no callers left, and an unused function that
// looks like protection is worse than no function -- so it is gone rather
// than kept for symmetry.

/// Mark the object `file` refers to for deletion.
///
/// BY HANDLE, so it cannot remove a different file. The object goes when the
/// last handle on it closes, which for a staged temporary is the moment the
/// `Staged` is dropped -- so the caller sees the removal happen at the end of
/// the scope rather than at this call, and a failure here is reported before
/// anything has been destroyed.
pub(crate) fn delete_by_handle(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    // `FILE_DISPOSITION_INFO` is a single `BOOLEAN`. Passed as one byte rather
    // than through the generated struct so this does not depend on the field's
    // spelling.
    let mut delete_it: u8 = 1;
    // SAFETY: a one-byte buffer, which is `FILE_DISPOSITION_INFO`'s whole
    // size, and a length that matches it.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            &mut delete_it as *mut u8 as *mut core::ffi::c_void,
            std::mem::size_of::<u8>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Clear a delete disposition set by [`delete_by_handle`], so the object
/// survives the closing of its handles after all.
///
/// WHY THIS EXISTS (cycle 17, Codex Cycle 16: "`fs_atomic.rs::commit_keeping_handle`
/// now attempts handle-based cleanup on flush failure, but a crash can leave
/// a protected temporary containing plaintext").
///
/// Cleanup code cannot run after a crash, so no amount of it closes that
/// window. What can is making the KERNEL the one that cleans up: a staged
/// temporary marked for deletion at the moment it is created is removed when
/// its last handle closes, and a process that dies has all its handles
/// closed by the system. The mark is then cleared immediately before the
/// install, which is what this call is for.
///
/// IT IS NOT FREE AND THE REMAINING WINDOW IS NAMED: between clearing the
/// mark and the rename there are two syscalls during which a crash would
/// still leave the temporary. That is a window of microseconds rather than
/// of the whole operation, and it is the smallest one this interface can
/// produce.
#[allow(dead_code)]
pub(crate) fn keep_by_handle(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    let mut delete_it: u8 = 0;
    // SAFETY: a one-byte buffer, which is `FILE_DISPOSITION_INFO`'s whole
    // size, and a length that matches it.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            &mut delete_it as *mut u8 as *mut core::ffi::c_void,
            std::mem::size_of::<u8>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Inspection
// ---------------------------------------------------------------------------

/// What an open file's security descriptor actually says.
#[derive(Debug)]
pub(crate) struct Observed {
    /// The owner is this process's user.
    pub owner_is_caller: bool,
    /// A DACL is present. A file with no DACL grants everyone everything.
    pub dacl_present: bool,
    /// The descriptor's control word carries `SE_DACL_PROTECTED`: the parent's
    /// inheritable ACEs are not applied to this file, and will not be when
    /// inheritance is next propagated.
    ///
    /// Read from the descriptor itself, which is a different and stronger fact
    /// than [`Observed::inherited`]. See the note in [`create_private`].
    pub protected: bool,
    /// An ACE carried `INHERITED_ACE`.
    pub inherited: bool,
    /// Every trustee granted access that is not this user, as a SID string.
    pub foreign_grants: Vec<String>,
    /// ACEs whose type this code does not classify. Counted, not ignored.
    pub unclassified_aces: usize,
}

/// Read `file`'s owner and DACL from the handle.
pub(crate) fn observe(file: &File, user: &UserSid) -> io::Result<Observed> {
    use std::os::windows::io::AsRawHandle;
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut psd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a handle we hold, and out-pointers we own. The descriptor the
    // call allocates is freed before returning; `owner` and `dacl` point into
    // it and are not used after that.
    let rc = unsafe {
        GetSecurityInfo(
            file.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut psd,
        )
    };
    let free = |p: PSECURITY_DESCRIPTOR| {
        if !p.is_null() {
            // SAFETY: freeing exactly the descriptor the call allocated, once.
            // Null-guarded, so a path that never got one may call this too.
            unsafe { LocalFree(p) };
        }
    };
    // FREED ON THE FAILURE PATH AS WELL, deliberately. A failing
    // `GetSecurityInfo` is documented not to allocate, so `psd` should still
    // be null here and this is a no-op — but "should still be null" is an
    // assumption about someone else's code, and the guard above costs
    // nothing. Every exit from this function now passes through `free`.
    if rc != 0 {
        free(psd);
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    // SAFETY: `owner` is either null or a valid SID inside `psd`. `IsValidSid`
    // first: `EqualSid`'s result on a malformed SID is not meaningful, and
    // reading it as "not the caller" would be the safe direction only by luck.
    let owner_is_caller = !owner.is_null()
        && unsafe { IsValidSid(owner) } != 0
        && unsafe { EqualSid(owner, user.as_psid()) } != 0;
    // THE CONTROL WORD, WHICH IS WHAT `SE_DACL_PROTECTED` LIVES IN. Read here
    // and refused in `require_owner_only`; until 2026-12-02 it was set at
    // creation and never read back, and the creation-site comment claimed
    // otherwise. A failure to read it is `false`, which is a refusal: an
    // unreadable control word cannot establish protection.
    let mut control: u16 = 0;
    let mut revision: u32 = 0;
    // SAFETY: the descriptor the call above allocated, and two out-words we
    // own.
    let got_control =
        unsafe { GetSecurityDescriptorControl(psd, &mut control, &mut revision) } != 0;
    let protected = got_control && (control & SE_DACL_PROTECTED as u16) != 0;
    if dacl.is_null() {
        free(psd);
        return Ok(Observed {
            owner_is_caller,
            dacl_present: false,
            protected,
            inherited: false,
            foreign_grants: Vec::new(),
            unclassified_aces: 0,
        });
    }
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: a valid ACL inside `psd` and a correctly sized out-structure.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            &mut info as *mut ACL_SIZE_INFORMATION as *mut core::ffi::c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        let e = io::Error::last_os_error();
        free(psd);
        return Err(e);
    }
    let mut inherited = false;
    let mut foreign_grants = Vec::new();
    let mut unclassified_aces = 0usize;
    // THE ACL'S OWN EXTENT, WHICH IS WHAT EVERY READ BELOW IS BOUNDED BY
    // (Codex Cycle 12, "full defensive bounds validation"). `GetAce` hands back
    // a pointer into this range and says nothing about how much of it the entry
    // is entitled to; `AceSize` is a number inside the entry, so it is a claim,
    // not a fact. Until 2026-12-02 this loop believed both: it took the address
    // of `SidStart` and passed it to `IsValidSid`, `EqualSid` and
    // `to_string_sid` without ever asking whether the trustee fitted inside the
    // entry, or the entry inside the list. `current_user` already bounds its SID
    // against the buffer the token filled -- the same lesson, applied in one of
    // the two places that needed it.
    let acl_base = dacl as usize;
    let acl_limit = acl_base.saturating_add(info.AclBytesInUse as usize);

    for i in 0..info.AceCount {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `i` is below the ACE count the call above reported.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 || ace.is_null() {
            unclassified_aces += 1;
            continue;
        }
        // THE ENTRY MUST LIE INSIDE THE LIST BEFORE ITS HEADER IS READ. An
        // unclassified entry is a refusal, so a list this code cannot walk
        // safely makes the file unacceptable rather than acceptable.
        let ace_addr = ace as usize;
        if ace_addr < acl_base
            || ace_addr.saturating_add(std::mem::size_of::<ACE_HEADER>()) > acl_limit
        {
            unclassified_aces += 1;
            continue;
        }
        // SAFETY: an `ACE_HEADER`'s worth of bytes inside the ACL, just checked.
        let header = unsafe { *(ace as *const ACE_HEADER) };
        // AND THE SIZE THE ENTRY DECLARES FOR ITSELF MUST ALSO FIT. A short
        // `AceSize` is how a malformed list makes a reader walk off the end of
        // it; a long one is how it makes a reader walk off the end of the
        // buffer.
        let ace_size = header.AceSize as usize;
        if ace_size < std::mem::size_of::<ACE_HEADER>()
            || ace_addr.saturating_add(ace_size) > acl_limit
        {
            unclassified_aces += 1;
            continue;
        }
        if header.AceFlags & INHERITED_ACE != 0 {
            inherited = true;
        }
        match header.AceType {
            // Both have the layout {header, mask, SidStart}, so the SID is at
            // the same offset in each. A DENIED ace only ever takes access
            // away, so its trustee is not a disclosure -- and its trustee is
            // therefore never dereferenced, which is why the bound below sits
            // inside the ALLOWED arm rather than around both.
            ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE => {
                if header.AceType == ACCESS_ALLOWED_ACE_TYPE {
                    // ROOM FOR A SID AT ALL, before a reference to `SidStart`
                    // is formed. Forming one inside an entry too small to hold
                    // it is undefined behaviour whatever is done with it
                    // afterwards, so this check has to come first.
                    if !ace_admits_sid(ace_size, SID_HEADER_BYTES) {
                        unclassified_aces += 1;
                        continue;
                    }
                    // SAFETY: an ACE of a type whose layout begins with
                    // ACCESS_ALLOWED_ACE's fields, of at least
                    // `SID_OFFSET + SID_HEADER_BYTES` bytes inside the ACL;
                    // `SidStart` is the first word of the trustee SID.
                    let psid = unsafe {
                        &(*(ace as *const ACCESS_ALLOWED_ACE)).SidStart as *const u32 as PSID
                    };
                    // SAFETY: a pointer to at least a SID header inside the
                    // ACL; `IsValidSid` reads the revision and sub-authority
                    // count, which is what establishes that there is a SID to
                    // measure.
                    if unsafe { IsValidSid(psid) } == 0 {
                        // A GRANT WHOSE TRUSTEE CANNOT BE READ IS NOT A
                        // HARMLESS GRANT. Counted as unclassified, which is a
                        // refusal, rather than compared with `EqualSid` whose
                        // answer on a malformed SID means nothing.
                        unclassified_aces += 1;
                        continue;
                    }
                    // AND THE WHOLE SID MUST FIT IN THE ENTRY. `IsValidSid`
                    // accepts a well-formed header; the sub-authorities that
                    // header announces are what `EqualSid` and `to_string_sid`
                    // go on to read, and they are only inside the entry if the
                    // entry is big enough to hold them.
                    // SAFETY: a SID `IsValidSid` has accepted.
                    let sid_len = unsafe { GetLengthSid(psid) } as usize;
                    if !ace_admits_sid(ace_size, sid_len) {
                        unclassified_aces += 1;
                        continue;
                    }
                    if unsafe { EqualSid(psid, user.as_psid()) } == 0 {
                        foreign_grants.push(UserSid::to_string_sid(psid));
                    }
                }
            }
            _ => unclassified_aces += 1,
        }
    }
    free(psd);
    Ok(Observed {
        owner_is_caller,
        dacl_present: true,
        protected,
        inherited,
        foreign_grants,
        unclassified_aces,
    })
}

// ---------------------------------------------------------------------------
// The directory a file is written into
// ---------------------------------------------------------------------------

/// `READ_CONTROL`: read an object's security descriptor and nothing else.
const READ_CONTROL: u32 = 0x0002_0000;
/// `FILE_FLAG_BACKUP_SEMANTICS`, without which a directory cannot be opened.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// `FILE_ATTRIBUTE_REPARSE_POINT`.
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// `S-1-5-18`, LocalSystem.
const SID_LOCAL_SYSTEM: &str = "S-1-5-18";
/// `S-1-5-32-544`, the local Administrators group.
const SID_ADMINISTRATORS: &str = "S-1-5-32-544";

/// What a directory's security descriptor says about who may read what is put
/// in it.
#[derive(Debug)]
pub(crate) struct ObservedDir {
    /// The directory is a reparse point (junction or symlink). Read from the
    /// same handle as its permissions, so the two facts are about one object.
    pub reparse: bool,
    /// Trustees granted access that are not this user, LocalSystem or the
    /// local Administrators group, as SID strings.
    pub foreign_grants: Vec<String>,
    /// ACEs whose type this code does not classify.
    pub unclassified_aces: usize,
    /// The descriptor's control word carries `SE_DACL_PROTECTED`: this
    /// directory does not inherit its parent's entries, now or when
    /// inheritance is next propagated.
    ///
    /// ADDED 2026-12-02, for `create_private_dir`'s readback. A directory
    /// created to shelter a plaintext backup from a permissive parent is only
    /// doing that job if it is protected from that parent, and Cycle 10's
    /// lesson was that this bit must be READ rather than assumed from the fact
    /// that setting it returned success.
    pub protected: bool,
    /// The directory's OWNER is this process's user.
    ///
    /// ADDED 2026-12-02 cycle 14 (Codex Cycle 13: the IPC fast path "does not
    /// establish owner or DACL protection"). An owner may rewrite a DACL
    /// whenever it likes, so "the current list grants only me" is not a
    /// property that HOLDS unless I am also the owner. A directory someone else
    /// owns can be narrowed by this process and widened again by its owner a
    /// microsecond later, and every check in between would pass.
    pub owner_is_caller: bool,
}

/// Read `dir`'s access-control list, and whether it is a reparse point, from
/// ONE handle.
///
/// WHY THIS EXISTS (Codex finding B4, added 2026-12-02). `migrate::
/// permissive_parent` inspected the parent directory's mode bits on Unix and
/// was `#[cfg(not(unix))] -> None` on Windows: on the platform this client
/// ships for, the directory a plaintext wallet is written into was never
/// looked at. `win_private`'s own header delegated the integrity half of the
/// problem to that function, which made the delegation vacuous.
///
/// ONE HANDLE, TWO FACTS, deliberately. The reparse check that already existed
/// used `symlink_metadata` on the path and the write resolved the path again
/// afterwards, so the thing checked and the thing written to were two
/// different lookups. `FILE_FLAG_OPEN_REPARSE_POINT` means a junction at the
/// name yields a handle to the junction rather than to its target, so both
/// answers below are about the object this call holds open.
///
/// SYSTEM AND ADMINISTRATORS ARE NOT FOREIGN. Every directory in a Windows
/// user profile grants them, they cannot be removed without breaking backup
/// and servicing, and an account in either already has the privileges to read
/// anything on the machine — refusing them would refuse every real
/// destination and teach an operator to bypass the check. The grants that
/// matter are the ones an ordinary second account can use: `Users`,
/// `Everyone`, `Authenticated Users`, and whatever a shared folder names.
pub(crate) fn observe_dir(dir: &Path, user: &UserSid) -> io::Result<ObservedDir> {
    let wide: Vec<u16> = OsStr::new(dir)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    // SAFETY: a NUL-terminated wide path; READ_CONTROL asks only for the
    // security descriptor, so this cannot disturb the directory.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            READ_CONTROL,
            SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a handle this call opened; `File` owns and closes it. A `File`
    // over a directory handle is used only for `as_raw_handle` below.
    let probe = unsafe { <File as std::os::windows::io::FromRawHandle>::from_raw_handle(handle) };

    // THE FACTS COME FROM THE DELEGATE, including whether this is a reparse
    // point. This function used to call `GetFileInformationByHandle` here,
    // compute `reparse` from it, and throw the answer away -- the delegate
    // makes the same call on the same handle and puts the bit in
    // `ObservedDir`. Removed in cycle 15: a computed-and-discarded value next
    // to a check is something a reader has to rule out.
    observe_dir_from_handle(&probe, user)
}

/// The same facts, read from a directory handle the caller already holds.
///
/// WHY THIS EXISTS (cycle 14). `observe_dir` opens the directory, reads the
/// facts, and closes it -- so a caller that then does I/O in that directory is
/// working on a second lookup, and the facts it checked were about whatever the
/// first lookup found. Codex's cycle-13 finding on the IPC path was exactly
/// that: "the check does not pin the directory for subsequent I/O". With this,
/// one handle answers the questions AND roots the reads.
///
/// The handle must carry `READ_CONTROL`; `win_nt::open_dir` asks for it.
pub(crate) fn observe_dir_from_handle(probe: &File, user: &UserSid) -> io::Result<ObservedDir> {
    use std::os::windows::io::AsRawHandle;
    let handle = probe.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: a live handle and a correctly sized out-structure.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let reparse = info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let o = observe(probe, user)?;
    // A directory with NO DACL grants everyone everything, which is the worst
    // case and must not read as "no foreign grants found".
    if !o.dacl_present {
        return Ok(ObservedDir {
            reparse,
            foreign_grants: vec![
                "(no access-control list at all, which admits every account)".to_string(),
            ],
            unclassified_aces: o.unclassified_aces,
            protected: o.protected,
            owner_is_caller: o.owner_is_caller,
        });
    }
    let foreign_grants = o
        .foreign_grants
        .into_iter()
        .filter(|s| s != SID_LOCAL_SYSTEM && s != SID_ADMINISTRATORS)
        .collect();
    Ok(ObservedDir {
        reparse,
        foreign_grants,
        unclassified_aces: o.unclassified_aces,
        protected: o.protected,
        owner_is_caller: o.owner_is_caller,
    })
}

pub(crate) fn set_owner_only(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    let user = current_user()?;
    let mut dacl = owner_only_dacl(&user)?;
    // SAFETY: a handle we hold and an initialized ACL that outlives the call.
    // PROTECTED_DACL_SECURITY_INFORMATION is what makes the new list replace
    // the inherited entries rather than sit alongside them.
    let rc = unsafe {
        SetSecurityInfo(
            file.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl.as_mut_ptr() as *const ACL,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    require_owner_only(file, &user).map_err(io::Error::other)
}

/// Fail closed unless `file` is readable only by this process's user.
///
/// Every one of these is a refusal, and each says which fact failed, because
/// "permission denied" on a wallet is the message people act on wrongly:
///
/// * no DACL at all -- which grants everyone everything;
/// * an owner that is not this user;
/// * a DACL that is not `SE_DACL_PROTECTED`, so the directory's inheritable
///   entries may be applied to it later even though none has been yet;
/// * an ACE inherited from the directory, meaning the protected DACL did not
///   take;
/// * any other trustee granted access;
/// * an ACE this code cannot classify, because an unclassified grant is still
///   a grant.
pub(crate) fn require_owner_only(file: &File, user: &UserSid) -> Result<(), String> {
    let o = observe(file, user).map_err(|e| {
        format!("its permissions could not be read back, so they are not established: {e}")
    })?;
    judge(&o)
}

/// The decision [`require_owner_only`] makes, separated from reading the
/// descriptor so that every refusal can be tested.
///
/// WHY THIS IS A SEPARATE FUNCTION (2026-12-02). The `protected` refusal could
/// not be tested through a real file on this host: a plain `create_new` in a
/// directory with no applicable inheritable entries comes back marked
/// protected anyway (measured — `w102`'s first draft asserted the opposite and
/// failed), so there was no way to produce a file that was private, uninherited
/// and unprotected. A condition that cannot be reached by any fixture is a
/// condition no test can cover, and an untested refusal in a security gate is
/// the same class of defect as finding B1 itself: code a reader believes runs.
///
/// Taking an `Observed` by value makes all five refusals reachable from a
/// synthetic descriptor, and leaves the FFI in `observe` where the real files
/// exercise it.
pub(crate) fn judge(o: &Observed) -> Result<(), String> {
    if !o.dacl_present {
        return Err(
            "it has no access-control list at all, which grants every account on \
                    this machine full access. The volume may not support permissions (FAT, \
                    exFAT, or some network shares); a wallet must not be written there"
                .into(),
        );
    }
    if !o.owner_is_caller {
        return Err("its owner is not the account that created it".into());
    }
    // THE ORDER OF THE FOUR CHECKS BELOW IS DELIBERATE: ACTUAL EXPOSURE
    // FIRST, THEN STRUCTURE.
    //
    // `inherited`, `unclassified_aces` and `foreign_grants` are facts about
    // who can read this file RIGHT NOW. `protected` is a fact about whether
    // the directory's entries may be applied to it LATER. All four refuse, so
    // the order changes no verdict — only which reason the operator is given
    // when more than one holds.
    //
    // This was written with `protected` first, and `w02` — the negative twin
    // that creates a file the old way in a directory granting `Users` — then
    // failed, because it asserts the refusal NAMES THE ACCOUNT that can read
    // the file. The test was right and the ordering was wrong: a file a second
    // account can read today is better described by saying so than by a
    // remark about inheritance propagation. The twin is unchanged.
    if o.inherited {
        return Err(
            "it inherited permissions from its directory, so the explicit \
                    owner-only list did not take effect"
                .into(),
        );
    }
    if o.unclassified_aces > 0 {
        return Err(format!(
            "{} of its access-control entries are of a kind this check cannot classify, and \
             an entry that cannot be read cannot be shown to be harmless",
            o.unclassified_aces
        ));
    }
    if !o.foreign_grants.is_empty() {
        return Err(format!(
            "it grants access to {} other than you: {}",
            if o.foreign_grants.len() == 1 {
                "an account".to_string()
            } else {
                format!("{} accounts", o.foreign_grants.len())
            },
            o.foreign_grants.join(", ")
        ));
    }
    // THE PROTECTED BIT, READ FROM THE DESCRIPTOR'S CONTROL WORD. Added
    // 2026-12-02 (Codex finding B1): the bit was set at creation and never
    // read back, while the creation-site comment claimed it was what the
    // readback checked.
    //
    // Reached when every check above passed, which is the case this catches
    // and nothing else did: a file with one owner-only entry, nothing
    // inherited and no foreign grant, whose control word did not come back
    // protected — so the directory's inheritable entries are not applied YET
    // and nothing stops them being applied the next time inheritance is
    // propagated onto it.
    if !o.protected {
        return Err(
            "its access-control list is not marked as protected from inheritance, so \
                    the directory's permissions may be applied to it later even though none \
                    has been yet. The volume may not support protected lists (FAT, exFAT, or \
                    some network shares); a wallet must not be written there"
                .into(),
        );
    }
    Ok(())
}
