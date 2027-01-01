//! Authenticated signing IPC between two separate non-privileged Windows
//! accounts.
//!
//! **Isolated development. Nothing here is wired into a shipped binary, and
//! participant signing stays disabled.** This module exists so the control that
//! would replace same-account signing trust is real, reviewable, tested code
//! rather than a design note.
//!
//! # The problem it solves
//!
//! Today a process that wants a payment authorized and the process that holds
//! the wallet run as the *same* Windows account. Nothing distinguishes them, so
//! "the caller is allowed to spend" is true by construction: any code running as
//! that account, including anything it was tricked into executing, can ask the
//! wallet to sign and be believed. That is same-account signing trust, and it is
//! the thing this module exists to remove.
//!
//! The replacement splits them. The **signer** runs as account `S` and holds the
//! wallet. The **requester** runs as account `R` and holds nothing. `R` asks,
//! `S` decides. For that to be worth anything, `S` must be able to answer four
//! questions about every request, and answer them from something `R` cannot
//! forge:
//!
//! 1. *Who is asking?* — [`ClientIdentity`], taken from the kernel.
//! 2. *May they ask for this?* — the allow-list, checked with `EqualSid`.
//! 3. *Exactly what are they asking for?* — [`Terms`] and its digest.
//! 4. *Have they asked before?* — the [`NonceLedger`], which survives a restart.
//!
//! # Why the caller's identity comes from the kernel
//!
//! A request cannot say who sent it. Anything in the message body — a username,
//! a SID string, a token — is chosen by the sender, so believing it is the same
//! as believing the sender. There are two mechanisms that do not have that
//! problem, and this module uses both:
//!
//! * **The pipe's DACL.** [`SigningServer::create`] builds a security descriptor
//!   granting the pipe to exactly two SIDs — the signer, and the one authorized
//!   requester — with no inherited ACEs and no `Everyone`. A process running as
//!   any other account is refused by the kernel at `CreateFile`, before a single
//!   byte of ours runs. This is the control that actually protects the pipe.
//!
//! * **`ImpersonateNamedPipeClient`.** Having been let in, the caller is then
//!   *named* by the kernel: the server impersonates the client on its own
//!   thread, reads `TokenUser` off the resulting thread token, and reverts. The
//!   SID that comes back is the account that opened this connection.
//!
//! The second is not redundant. A DACL can be got wrong, and a DACL says who
//! *may* connect, not who *did*. Every refusal and every authorization is
//! recorded against the SID the kernel gave, so the audit trail names a
//! principal rather than a process.
//!
//! **Why not `GetNamedPipeClientProcessId`.** It returns a pid, and a pid must
//! then be re-looked-up with `OpenProcess` to reach a token. Between the two
//! calls the process can exit and the number be reissued, so what is examined
//! need not be what connected. Impersonation has no such gap: it is bound to the
//! connection, not to a number that describes it. (The rule, learned the hard
//! way elsewhere in this tree: own a handle, never re-look-up a pid.)
//!
//! # Binding the signature to the terms
//!
//! A protocol where the requester sends terms and the signer returns a signature
//! "for that request" can still sign the wrong thing: if the bytes that are
//! hashed are not derived from the same canonical form the signer validated,
//! the two can drift. So the only thing this module ever authorizes is
//! [`Terms::digest`] — a digest over a canonical encoding that includes the
//! chain id, the recipient, the amount, the fee, the nonce and the expiry. The
//! requester sends its own computation of that digest, the signer recomputes it
//! from the terms, and a mismatch is refused rather than reconciled. The reply
//! echoes the digest, so the requester can check it got an authorization for
//! what it asked and not for something adjacent.
//!
//! Nothing is signed for terms whose `expires_at_ms` has passed, so a captured
//! request has a bounded life even before the nonce ledger is consulted.
//!
//! # Replay, restart and sudden death
//!
//! The ledger records every nonce the signer has *begun* to act on, and it is
//! flushed to disk **before** the authorizer is called, not after. That ordering
//! is the whole of the crash story:
//!
//! * Flushed after signing, a crash in between leaves a signature in the world
//!   and no record of it, so the same nonce authorizes a second payment.
//! * Flushed before, a crash in between leaves a burnt nonce and no signature.
//!   The requester must mint a new nonce and ask again, which is a retry, and it
//!   is the failure that costs nothing.
//!
//! So the ledger is deliberately a record of *attempts*, not of successes, and
//! [`NonceLedger::load`] replays it on restart. If either side dies mid-exchange
//! the connection breaks, the server's read or write fails, and the request
//! simply does not complete — there is no partial state to resume, because a
//! request is one connection and one exchange.
//!
//! # What this module is not given
//!
//! It never sees a key, a passphrase or a wallet. [`SigningServer::serve_one`]
//! takes an authorizer callback and hands it validated terms; producing the
//! authorization is the wallet's business, behind whatever gate the wallet
//! already has. An IPC layer that held key material would be one more place to
//! lose it, and the tests here would have had to carry a real wallet to run.
//!
//! # What is NOT established here
//!
//! Every test in this file runs as one Windows account, because creating a
//! second one needs an administrator and is not this cycle's to do. So the
//! rejection path is exercised by authorizing a SID *other* than the test's own
//! and watching a real connection be refused — which proves the comparison, the
//! refusal and the record — but **not** that the kernel denies a genuinely
//! different non-privileged principal at the pipe's DACL. That remains an open
//! implementation requirement until two accounts have been tried, and it is
//! stated as such rather than inferred from these tests passing.

#![cfg(windows)]

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE, ERROR_NO_DATA,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    ACL, EqualSid, GetTokenInformation, PSID, RevertToSelf, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, DisconnectNamedPipe, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};

/// `SECURITY_DESCRIPTOR_REVISION`, not re-exported by `windows-sys`.
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
/// `ACL_REVISION`.
const ACL_REVISION: u32 = 2;
/// `ACCESS_ALLOWED_ACE_TYPE`.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

/// One instance at a time. A second concurrent instance would be a second
/// queue of requests against one wallet, which is not a thing this protocol
/// has a story for.
const MAX_INSTANCES: u32 = 1;

/// HOW LONG ONE CALLER MAY HOLD THE ONLY PIPE INSTANCE.
///
/// Five seconds, matching `send_boundary::PEER_TIMEOUT` on the Unix side,
/// because it is the same decision about the same kind of caller and two
/// different numbers would be two different policies.
const IO_DEADLINE: Duration = Duration::from_secs(5);

/// A thread handle that another thread may use.
///
/// `HANDLE` is a raw pointer, so it is not `Send`. This type says that sending
/// THIS handle is sound and says nothing about any other: it is a duplicated
/// reference to a kernel object, it is only ever passed to
/// [`CancelSynchronousIo`], and it is closed by the thread that made it after
/// the watchdog has joined.
struct ThreadHandle(HANDLE);

// SAFETY: a duplicated thread handle is a process-wide kernel object reference,
// valid from any thread of this process, and the only use made of it is a call
// that is explicitly documented to be made from another thread.
unsafe impl Send for ThreadHandle {}

/// Run a blocking pipe operation with a deadline, and CANCEL it if it overruns.
///
/// THIS IS ITEM 5 OF `docs/release/M-14-Completion-Scope-2026-12-31.md`, and
/// both halves of that item are the same defect wearing two hats:
///
/// 1. **The reply flush.** On a named pipe `FlushFileBuffers` does not return
///    until the client has read everything. An authorized requester that sends
///    a valid request and then never reads its reply holds the pipe -- and
///    since `MAX_INSTANCES` is one, the pipe is the whole service.
/// 2. **The read that precedes identification.** Windows will not name a
///    caller until it has spoken (`ERROR_CANNOT_IMPERSONATE`), so the server
///    must read first. `read_request` caps that read in BYTES, which stops a
///    caller flooding it -- and does nothing at all about a caller that sends
///    one byte and then stops, because the cap is never reached. A byte cap is
///    not a time bound and the scope document said so: "the bound has to be
///    enforced, not just documented".
///
/// WHY CANCELLATION AND NOT OVERLAPPED I/O. The scope document proposed
/// overlapped I/O. That would work for `ReadFile` and `WriteFile` and NOT for
/// `FlushFileBuffers`, which has no overlapped form at all -- so half the item
/// would have stayed open, and the pipe would have been converted to
/// `FILE_FLAG_OVERLAPPED` mode, changing every I/O path in this file including
/// the ones whose 30 tests currently pass. `CancelSynchronousIo` bounds a
/// blocking call without changing what the call is, which closes both halves
/// and leaves the protocol exactly as it was.
///
/// FAIL CLOSED IF THE DEADLINE CANNOT BE ARMED. If the thread handle cannot be
/// duplicated, this returns an error rather than running the operation
/// unbounded. An unbounded blocking read on the only pipe instance is the thing
/// this function exists to prevent, and doing it anyway because the guard could
/// not be set up would be the guard failing open.
fn with_io_deadline<T>(what: &str, f: impl FnOnce() -> T) -> io::Result<T> {
    let mut dup: HANDLE = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` and `GetCurrentThread` return pseudo-handles
    // valid in this call; `dup` is a live out-parameter. A pseudo-handle means
    // "whichever thread is asking" and is useless to the watchdog, which is why
    // it is duplicated into a real one.
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut dup,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        return Err(io::Error::other(format!(
            "the {what} deadline could not be armed ({}), so the operation was not \
             attempted: a blocking pipe operation with no deadline is how one caller \
             holds the only pipe instance",
            io::Error::last_os_error()
        )));
    }
    let thread = ThreadHandle(dup);
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        let thread = thread;
        match done_rx.recv_timeout(IO_DEADLINE) {
            // Finished in time, or this thread unwound: either way, cancel
            // nothing. A cancellation issued after the operation returned would
            // land on whatever that thread does next.
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // SAFETY: a duplicated handle to a live thread of this process;
                // the serving thread cannot finish and close it while this
                // watchdog is still running, because it joins us first.
                unsafe { CancelSynchronousIo(thread.0) };
            }
        }
    });
    let out = f();
    let _ = done_tx.send(());
    let _ = watchdog.join();
    // SAFETY: the watchdog has joined, so nothing else holds this handle.
    unsafe { CloseHandle(dup) };
    Ok(out)
}

// =====================================================================
// SIDs
// =====================================================================

/// A security identifier, held by value.
///
/// The token a SID is read out of is closed immediately, so a `PSID` pointing
/// into it would dangle. Everything here therefore copies the bytes out and
/// compares through Win32 rather than by looking at them: `EqualSid` knows what
/// a SID is, and `==` on byte slices only knows what a byte is. (They agree for
/// a canonical SID, which is exactly why comparing bytes is tempting and why it
/// is the wrong habit to build.)
#[derive(Clone, PartialEq, Eq)]
pub struct Sid {
    bytes: Vec<u8>,
}

impl Sid {
    fn as_psid(&self) -> PSID {
        self.bytes.as_ptr() as PSID
    }

    /// The raw bytes. Test-only, and used to prove the structure is a SID
    /// rather than to compare two of them.
    #[cfg(test)]
    /// Build a `Sid` from raw bytes, for tests that need a well-known principal.
    #[cfg(test)]
    pub(crate) fn from_bytes_for_test(bytes: Vec<u8>) -> Sid {
        Sid { bytes }
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// `S-1-5-21-…`. No account-name lookup: that can reach a domain
    /// controller, and this runs in an offline, Tor-only client.
    pub fn to_sid_string(&self) -> String {
        let mut out: *mut u16 = std::ptr::null_mut();
        // SAFETY: `as_psid` points at this struct's own live buffer; the string
        // the call allocates is freed before returning.
        let ok = unsafe { ConvertSidToStringSidW(self.as_psid(), &mut out) };
        if ok == 0 || out.is_null() {
            return "(a SID that could not be rendered)".into();
        }
        let mut len = 0usize;
        // SAFETY: the call succeeded, so `out` is a NUL-terminated wide string.
        unsafe {
            while *out.add(len) != 0 {
                len += 1;
            }
        }
        let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(out, len) });
        unsafe { windows_sys::Win32::Foundation::LocalFree(out as *mut _) };
        s
    }

    /// Parse `S-1-5-21-…` back into a `Sid`, decided by Win32.
    ///
    /// The symmetric inverse of [`to_sid_string`](Self::to_sid_string), and
    /// **necessary rather than convenient**: without it the authorized requester
    /// can only ever be a SID obtained programmatically in the same process, so
    /// an operator cannot name one in a configuration file and the signing
    /// boundary has no deployable form at all.
    ///
    /// Like the rest of this module it performs **no account-name lookup**. A
    /// name such as `DESKTOP\alice` is refused, not resolved, because resolving
    /// one can reach a domain controller — a network call on a path whose whole
    /// purpose is to decide trust locally. The caller obtains the string with
    /// `whoami /user` in a session owned by that principal.
    pub fn from_sid_string(s: &str) -> io::Result<Sid> {
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        // Refuse anything that is not already a SID string, so a mistyped account
        // name fails here rather than becoming a lookup.
        if !s.starts_with("S-1-") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a SID string: this function never resolves an account name",
            ));
        }
        let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let mut psid: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and outlives the call; the SID the
        // call allocates is copied out and freed below.
        let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut psid) };
        if ok == 0 || psid.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call succeeded, so `psid` is a valid SID.
        let len = unsafe { windows_sys::Win32::Security::GetLengthSid(psid) } as usize;
        if len == 0 {
            // SAFETY: psid came from ConvertStringSidToSidW.
            unsafe { windows_sys::Win32::Foundation::LocalFree(psid) };
            return Err(io::Error::other("the parsed SID has no length"));
        }
        // SAFETY: `len` is the SID's own reported length.
        let bytes = unsafe { std::slice::from_raw_parts(psid as *const u8, len) }.to_vec();
        // SAFETY: freed exactly once, after the copy.
        unsafe { windows_sys::Win32::Foundation::LocalFree(psid) };
        Ok(Sid { bytes })
    }

    /// Whether two SIDs name the same principal, decided by Win32.
    ///
    /// A failure to decide is **not** equality. `EqualSid` returns false both
    /// for "different" and for "could not tell", and this function keeps that
    /// conflation on the safe side: the caller uses it to grant, so anything
    /// other than a definite yes must read as no.
    pub fn same_principal(&self, other: &Sid) -> bool {
        // SAFETY: both point at live buffers owned by `self` and `other`.
        unsafe { EqualSid(self.as_psid(), other.as_psid()) != 0 }
    }
}

impl std::fmt::Debug for Sid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sid({})", self.to_sid_string())
    }
}

/// Read `TokenUser` out of an already-open token handle.
fn sid_from_token(token: HANDLE) -> io::Result<Sid> {
    let mut needed: u32 = 0;
    // SAFETY: the probing form, which is documented to fail and set `needed`.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
        return Err(io::Error::other(
            "the token reported a user structure smaller than TOKEN_USER",
        ));
    }
    // `u64` elements give alignment 8, which `TOKEN_USER` requires. The length
    // is rounded up, never down, so the call still gets what it asked for.
    let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    let cap = words * std::mem::size_of::<u64>();
    let mut got = needed;
    // SAFETY: `buf` is `cap >= needed` bytes, correctly aligned for TOKEN_USER.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut _,
            cap as u32,
            &mut got,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so the buffer holds a TOKEN_USER whose `Sid`
    // points inside it.
    let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let psid = tu.User.Sid;
    if psid.is_null() {
        return Err(io::Error::other("the token's user SID is null"));
    }
    // SAFETY: a valid SID; `GetLengthSid` reports its true size.
    let len = unsafe { windows_sys::Win32::Security::GetLengthSid(psid) } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `len` bytes from `psid` is exactly the SID.
    let bytes = unsafe { std::slice::from_raw_parts(psid as *const u8, len) }.to_vec();
    Ok(Sid { bytes })
}

/// The account this process is running as.
pub fn current_account() -> io::Result<Sid> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a pseudo-handle for this process; `token` is written on success.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let r = sid_from_token(token);
    // SAFETY: `token` was opened above and is not used again.
    unsafe { CloseHandle(token) };
    r
}

// =====================================================================
// THE REQUEST AND WHAT IS ACTUALLY SIGNED
// =====================================================================

/// What a requester is asking to have authorized.
///
/// Every field is part of the digest. `chain_id` is in there so an
/// authorization for one network cannot be replayed onto another, which is the
/// same reason the chain id is in a transaction sighash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terms {
    pub chain_id: u32,
    pub to: String,
    pub amount_stardust: u64,
    pub fee_stardust: u64,
    pub nonce: String,
    pub expires_at_ms: u64,
}

impl Terms {
    /// The canonical encoding, and the only thing ever hashed.
    ///
    /// Length-prefixed rather than delimited. With a delimiter, a recipient
    /// containing that delimiter lets two different sets of terms encode
    /// identically, and the signer would then be authorizing an ambiguity. A
    /// length prefix cannot be confused that way.
    fn canonical(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(96 + self.to.len() + self.nonce.len());
        v.extend_from_slice(b"veltris-sign-ipc-v1\0");
        v.extend_from_slice(&self.chain_id.to_le_bytes());
        let to = self.to.as_bytes();
        v.extend_from_slice(&(to.len() as u64).to_le_bytes());
        v.extend_from_slice(to);
        v.extend_from_slice(&self.amount_stardust.to_le_bytes());
        v.extend_from_slice(&self.fee_stardust.to_le_bytes());
        let n = self.nonce.as_bytes();
        v.extend_from_slice(&(n.len() as u64).to_le_bytes());
        v.extend_from_slice(n);
        v.extend_from_slice(&self.expires_at_ms.to_le_bytes());
        v
    }

    /// The digest the signer authorizes, as lowercase hex.
    pub fn digest(&self) -> String {
        hex::encode(blake3::hash(&self.canonical()).as_bytes())
    }

    /// Wire form: one line per field, length-delimited values, so parsing
    /// cannot be confused by a value containing the separator.
    fn encode(&self) -> String {
        format!(
            "chain_id={}\nto={}:{}\namount={}\nfee={}\nnonce={}:{}\nexpires={}\ndigest={}\n\n",
            self.chain_id,
            self.to.len(),
            self.to,
            self.amount_stardust,
            self.fee_stardust,
            self.nonce.len(),
            self.nonce,
            self.expires_at_ms,
            self.digest()
        )
    }

    /// Parse the wire form, returning the terms and the digest the sender
    /// *claimed*. The two are deliberately kept apart: the caller must compare
    /// the claim against a recomputation, and cannot do that if parsing has
    /// already reconciled them.
    fn decode(text: &str) -> Result<(Terms, String), String> {
        fn field<'a>(text: &'a str, key: &str) -> Result<&'a str, String> {
            text.lines()
                .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
                .ok_or_else(|| format!("the request has no `{key}` field"))
        }
        fn counted(raw: &str, key: &str) -> Result<String, String> {
            let (n, rest) = raw
                .split_once(':')
                .ok_or_else(|| format!("`{key}` is not length-prefixed"))?;
            let n: usize = n
                .parse()
                .map_err(|_| format!("`{key}`'s length prefix is not a number"))?;
            if rest.len() != n {
                return Err(format!(
                    "`{key}` declares {n} bytes and carries {}",
                    rest.len()
                ));
            }
            Ok(rest.to_string())
        }
        fn num<T: std::str::FromStr>(text: &str, key: &str) -> Result<T, String> {
            field(text, key)?
                .trim()
                .parse()
                .map_err(|_| format!("`{key}` is not a number"))
        }
        let terms = Terms {
            chain_id: num(text, "chain_id")?,
            to: counted(field(text, "to")?, "to")?,
            amount_stardust: num(text, "amount")?,
            fee_stardust: num(text, "fee")?,
            nonce: counted(field(text, "nonce")?, "nonce")?,
            expires_at_ms: num(text, "expires")?,
        };
        let claimed = field(text, "digest")?.trim().to_string();
        Ok((terms, claimed))
    }
}

/// Why a request was refused. Every variant is a refusal; there is no variant
/// that means "allowed anyway".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The connection came from an account that is not the authorized one.
    WrongPrincipal { saw: String, expected: String },
    /// The kernel would not name the caller. Refused rather than guessed.
    PrincipalUnknown(String),
    /// The request did not parse.
    Malformed(String),
    /// The sender's digest is not the digest of the terms it sent.
    TermsNotBound { claimed: String, recomputed: String },
    /// `expires_at_ms` is in the past.
    Expired { expires_at_ms: u64, now_ms: u64 },
    /// This nonce has been acted on before, in this run or a previous one.
    Replay { nonce: String },
    /// The authorizer itself declined.
    AuthorizerDeclined(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::WrongPrincipal { saw, expected } => write!(
                f,
                "refused: this connection is from {saw}, and only {expected} may ask"
            ),
            Refusal::PrincipalUnknown(e) => write!(
                f,
                "refused: the caller could not be identified by the kernel ({e}), \
                 and an unidentified caller is never authorized"
            ),
            Refusal::Malformed(e) => write!(f, "refused: {e}"),
            Refusal::TermsNotBound {
                claimed,
                recomputed,
            } => write!(
                f,
                "refused: the request's digest is {claimed} but its terms hash to \
                 {recomputed}, so the signature would not have been for what was sent"
            ),
            Refusal::Expired {
                expires_at_ms,
                now_ms,
            } => write!(
                f,
                "refused: these terms expired at {expires_at_ms} and it is now {now_ms}"
            ),
            Refusal::Replay { nonce } => write!(
                f,
                "refused: nonce {nonce} has already been acted on, so this is a replay"
            ),
            Refusal::AuthorizerDeclined(e) => write!(f, "refused by the wallet: {e}"),
        }
    }
}

/// Who connected, as the kernel reports it.
#[derive(Debug, Clone)]
pub struct ClientIdentity {
    pub sid: Sid,
}

/// What one served request did.
#[derive(Debug)]
pub enum Served {
    Authorized {
        client: ClientIdentity,
        terms: Terms,
        digest: String,
    },
    Refused {
        client: Option<ClientIdentity>,
        refusal: Refusal,
    },
}

// =====================================================================
// THE NONCE LEDGER
// =====================================================================

/// Every nonce the signer has begun to act on, durable across a restart.
///
/// Append-only, one nonce per line, flushed and `FlushFileBuffers`-ed before
/// the authorizer is called. See the module note on ordering: this records
/// *attempts*, not successes, on purpose.
pub struct NonceLedger {
    path: PathBuf,
    seen: std::collections::BTreeSet<String>,
}

impl NonceLedger {
    /// Open a ledger, replaying whatever a previous run left behind.
    pub fn load(path: &Path) -> io::Result<NonceLedger> {
        let mut seen = std::collections::BTreeSet::new();
        if path.exists() {
            let text = std::fs::read_to_string(path)?;
            for line in text.lines() {
                let t = line.trim();
                if !t.is_empty() {
                    seen.insert(t.to_string());
                }
            }
        }
        Ok(NonceLedger {
            path: path.to_path_buf(),
            seen,
        })
    }

    pub fn has(&self, nonce: &str) -> bool {
        self.seen.contains(nonce)
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }

    /// Burn a nonce and make that durable before returning.
    ///
    /// A nonce containing a newline would write two ledger lines and burn
    /// something other than what it names, so it is refused outright rather
    /// than escaped.
    pub fn burn(&mut self, nonce: &str) -> io::Result<()> {
        if nonce.is_empty() || nonce.contains(['\n', '\r']) {
            return Err(io::Error::other(
                "a nonce may not be empty or contain a line break",
            ));
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        f.write_all(nonce.as_bytes())?;
        f.write_all(b"\n")?;
        f.flush()?;
        // Durable, not merely written: a flush to the OS is not a flush to the
        // platter, and the whole point of the ordering is to survive the crash
        // that happens between these two lines and the signature.
        let h = f.as_raw_handle() as HANDLE;
        // SAFETY: `h` is this file's live handle.
        if unsafe { windows_sys::Win32::Storage::FileSystem::FlushFileBuffers(h) } == 0 {
            return Err(io::Error::last_os_error());
        }
        self.seen.insert(nonce.to_string());
        Ok(())
    }
}

// =====================================================================
// THE SERVER
// =====================================================================

/// A named-pipe signing server bound to exactly one authorized requester.
///
/// There is deliberately no way to build one of these without naming that
/// principal: no `Option`, no default, no "allow the current account if none is
/// configured". Same-account trust is not a fallback here because it is not
/// representable.
impl std::fmt::Debug for SigningServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the handle and never the DACL: a Debug line ends up in logs.
        write!(
            f,
            "SigningServer {{ name: {}, authorized: {} }}",
            self.name,
            self.authorized.to_sid_string()
        )
    }
}

pub struct SigningServer {
    pipe: OwnedHandle,
    name: String,
    authorized: Sid,
    #[allow(dead_code)]
    own: Sid,
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Build a DACL granting pipe access to exactly the SIDs given, in order.
///
/// Returned as `Vec<u64>` so the allocation is 8-aligned, which `ACL` requires
/// and a `Vec<u8>` does not guarantee.
fn dacl_for(sids: &[(&Sid, u32)]) -> io::Result<Vec<u64>> {
    // ACL header, then one ACCESS_ALLOWED_ACE per SID. An ACE is a 4-byte
    // header, a 4-byte mask, then the SID inline, each rounded up to 4.
    let mut size = std::mem::size_of::<ACL>();
    for (s, _) in sids {
        size += 8 + s.bytes.len();
        size = size.div_ceil(4) * 4;
    }
    let words = size.div_ceil(8);
    let mut buf = vec![0u64; words];
    let acl = buf.as_mut_ptr() as *mut ACL;
    // SAFETY: `buf` is at least `size` bytes and 8-aligned.
    let ok = unsafe {
        windows_sys::Win32::Security::InitializeAcl(acl, (words * 8) as u32, ACL_REVISION)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    for (s, mask) in sids {
        // SAFETY: `acl` was initialized above with room for these ACEs, and
        // each SID points at a live buffer.
        let ok = unsafe {
            windows_sys::Win32::Security::AddAccessAllowedAce(acl, ACL_REVISION, *mask, s.as_psid())
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    debug_assert_eq!(ACCESS_ALLOWED_ACE_TYPE, 0, "ACE type is the allowed one");
    Ok(buf)
}

impl SigningServer {
    /// Create the pipe, readable and writable by the signer and by exactly one
    /// requester, and by nobody else.
    ///
    /// `PIPE_REJECT_REMOTE_CLIENTS` is set because this is local IPC between two
    /// local accounts; a named pipe is reachable over SMB by default, and a
    /// signing endpoint that answers the network is a different and much larger
    /// thing than the one being built here.
    pub fn create(pipe_name: &str, authorized_requester: &Sid) -> io::Result<SigningServer> {
        let own = current_account()?;
        if own.same_principal(authorized_requester) {
            // Not a safety property, a clarity one: a server whose authorized
            // requester is itself proves nothing about cross-account access, and
            // a test that did it by accident would look like it had passed.
            return Err(io::Error::other(
                "the authorized requester is this very account, so this configuration \
                 would be same-account trust wearing a pipe. Name the other account.",
            ));
        }
        Self::create_inner(pipe_name, authorized_requester, own)
    }

    fn create_inner(
        pipe_name: &str,
        authorized_requester: &Sid,
        own: Sid,
    ) -> io::Result<SigningServer> {
        let mut dacl = dacl_for(&[
            (&own, FILE_GENERIC_READ | FILE_GENERIC_WRITE),
            (authorized_requester, FILE_GENERIC_READ | FILE_GENERIC_WRITE),
        ])?;
        let mut sd = unsafe { std::mem::zeroed::<SECURITY_DESCRIPTOR>() };
        // SAFETY: `sd` is a zeroed descriptor of the right type.
        if unsafe {
            windows_sys::Win32::Security::InitializeSecurityDescriptor(
                &mut sd as *mut _ as *mut _,
                SECURITY_DESCRIPTOR_REVISION,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `dacl` outlives the descriptor's use below. `present = 1`,
        // `defaulted = 0`: this DACL is stated, not inherited, so nothing is
        // added to it by the system.
        if unsafe {
            windows_sys::Win32::Security::SetSecurityDescriptorDacl(
                &mut sd as *mut _ as *mut _,
                1,
                dacl.as_mut_ptr() as *mut ACL,
                0,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: &mut sd as *mut _ as *mut _,
            bInheritHandle: 0,
        };
        let wname = wide(pipe_name);
        // SAFETY: `wname` is NUL-terminated and `sa` points at the live
        // descriptor and DACL above, both of which outlive this call.
        let h = unsafe {
            windows_sys::Win32::System::Pipes::CreateNamedPipeW(
                wname.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                MAX_INSTANCES,
                8192,
                8192,
                0,
                &sa,
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(SigningServer {
            // SAFETY: `h` is a fresh, valid handle this struct now owns.
            pipe: unsafe { OwnedHandle::from_raw_handle(h as _) },
            name: pipe_name.to_string(),
            authorized: authorized_requester.clone(),
            own,
        })
    }

    /// `create` without the "not your own account" check.
    ///
    /// **Test-only, and it cannot establish the thing the check is about.**
    /// Every test here runs as one Windows account, so the only way to exercise
    /// the *accepting* path is to authorize the account the test is already
    /// running as — which [`SigningServer::create`] refuses on purpose. This
    /// exists so the happy path (terms binding, replay, burn ordering, the
    /// reply) can be tested at all, and the refusal it skips is itself tested
    /// in `create_refuses_to_authorize_its_own_account`.
    ///
    /// What a green run of those tests does NOT show is that a different
    /// non-privileged principal is denied by the pipe's DACL. That needs two
    /// accounts and stays open.
    #[cfg(test)]
    pub(crate) fn create_unchecked(
        pipe_name: &str,
        authorized_requester: &Sid,
    ) -> io::Result<SigningServer> {
        let own = current_account()?;
        Self::create_inner(pipe_name, authorized_requester, own)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Read the pipe's own DACL back off its handle.
    ///
    /// A descriptor the code *set* and a descriptor the kernel *holds* are two
    /// different claims, and only the second one is evidence. Returns the ACE
    /// count and the SID strings the kernel reports, so a test can assert the
    /// pipe is reachable by exactly two principals and name them.
    pub fn observed_dacl(&self) -> io::Result<Vec<(String, u32)>> {
        use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut psd: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: the handle is live; the call allocates `psd`, freed below.
        let rc = unsafe {
            GetSecurityInfo(
                self.pipe.as_raw_handle() as HANDLE,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut pdacl,
                std::ptr::null_mut(),
                &mut psd,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let mut out = Vec::new();
        if !pdacl.is_null() {
            // SAFETY: a valid ACL from the kernel.
            let count = unsafe { (*pdacl).AceCount } as u32;
            for i in 0..count {
                let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
                // SAFETY: `i < AceCount`.
                if unsafe { windows_sys::Win32::Security::GetAce(pdacl, i, &mut ace) } == 0 {
                    continue;
                }
                // An ACCESS_ALLOWED_ACE is: type, flags, size, mask, then the
                // SID inline. Read the mask and the SID at their fixed offsets
                // rather than trusting a struct layout this crate does not
                // re-export for every ACE kind.
                let p = ace as *const u8;
                // SAFETY: the ACE is at least a header plus a mask plus a SID.
                let (ty, mask) = unsafe {
                    (
                        *p,
                        u32::from_le_bytes([*p.add(4), *p.add(5), *p.add(6), *p.add(7)]),
                    )
                };
                if ty != ACCESS_ALLOWED_ACE_TYPE {
                    out.push((format!("(ACE type {ty}, not an allow)"), mask));
                    continue;
                }
                let psid = unsafe { p.add(8) } as PSID;
                let len = unsafe { windows_sys::Win32::Security::GetLengthSid(psid) } as usize;
                let bytes = unsafe { std::slice::from_raw_parts(psid as *const u8, len) }.to_vec();
                out.push((Sid { bytes }.to_sid_string(), mask));
            }
        }
        // SAFETY: `psd` was allocated by `GetSecurityInfo`.
        unsafe { windows_sys::Win32::Foundation::LocalFree(psd) };
        Ok(out)
    }

    /// Wait for one connection, serve it, and disconnect.
    ///
    /// `authorize` is called **only** with terms that have been identified,
    /// bound to their digest, found unexpired and found un-replayed, and only
    /// after the nonce is durably burnt.
    pub fn serve_one<F>(
        &mut self,
        ledger: &mut NonceLedger,
        now_ms: u64,
        mut authorize: F,
    ) -> io::Result<Served>
    where
        F: FnMut(&ClientIdentity, &Terms) -> Result<String, String>,
    {
        let h = self.pipe.as_raw_handle() as HANDLE;
        // SAFETY: a live server-end pipe handle; no OVERLAPPED in blocking mode.
        let ok = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) };
        if ok == 0 {
            let e = io::Error::last_os_error();
            match e.raw_os_error().map(|c| c as u32) {
                // A client that connected between CreateNamedPipeW and here is
                // connected, not an error.
                Some(ERROR_PIPE_CONNECTED) => {}
                // THE CALLER WAS ALREADY GONE.
                //
                // If a client connects and closes before the server reaches
                // `ConnectNamedPipe`, Windows fails it with ERROR_NO_DATA (232,
                // "The pipe is being closed") or ERROR_BROKEN_PIPE. This is not
                // a server fault and must not be returned to the caller as an
                // I/O error: it is a request that arrived, said nothing, and
                // went away, which is exactly the fail-closed case -- nothing
                // identified, nothing parsed, nothing burnt, nothing signed.
                //
                // Found by this module's own `a_requester_that_dies_mid_request`
                // test, which passed on its own for a hundred runs and failed
                // once inside the full 2,018-test suite, where the server thread
                // is scheduled late enough for the race to open. A test that
                // only runs alone would never have seen it.
                Some(ERROR_NO_DATA) | Some(ERROR_BROKEN_PIPE) => {
                    // SAFETY: live handle.
                    unsafe { DisconnectNamedPipe(h) };
                    return Ok(Served::Refused {
                        client: None,
                        refusal: Refusal::Malformed(format!(
                            "the caller closed the connection before sending anything ({e})"
                        )),
                    });
                }
                _ => return Err(e),
            }
        }
        let result = self.serve_connected(h, ledger, now_ms, &mut authorize);
        // FLUSH BEFORE DISCONNECT, OR THE REPLY IS TRUNCATED.
        //
        // `DisconnectNamedPipe` discards whatever is still in the pipe's buffer,
        // so a server that writes and immediately disconnects delivers however
        // much of the reply the client happened to have read already. Found by
        // this module's own test, which got back
        // `"ok\ndigest=df8f98879062c84d73c965"` -- a digest cut in half, which
        // a requester checking the echo would have rejected as a mismatch and
        // blamed on the signer.
        //
        // On a named pipe `FlushFileBuffers` blocks until the client has read
        // everything. That is the behaviour needed here and it is also the
        // residual risk: an authorized requester that connects, sends a valid
        // request and then never reads the reply holds the single pipe
        // instance. The pipe's DACL means that can only be the one authorized
        // principal, so it is a self-inflicted stall rather than a way in --
        // but bounding it needs overlapped I/O and a deadline, and that is
        // recorded as open rather than hidden here.
        //
        // BOUNDED SINCE ITEM 5. See `with_io_deadline`: the flush still waits
        // for the client to read its reply, which is the behaviour needed here,
        // but it no longer waits for ever. A requester that never reads is
        // released after IO_DEADLINE and the pipe is returned to service; the
        // reply it did not collect is discarded by `DisconnectNamedPipe`, which
        // is the same thing that happens to a requester that goes away.
        //
        // SAFETY: live handle.
        let _ = with_io_deadline("reply flush", || unsafe {
            windows_sys::Win32::Storage::FileSystem::FlushFileBuffers(h)
        });
        // SAFETY: live handle.
        unsafe { DisconnectNamedPipe(h) };
        result
    }

    fn serve_connected<F>(
        &self,
        h: HANDLE,
        ledger: &mut NonceLedger,
        now_ms: u64,
        authorize: &mut F,
    ) -> io::Result<Served>
    where
        F: FnMut(&ClientIdentity, &Terms) -> Result<String, String>,
    {
        // ---- 1. read the bytes, from a caller not yet named ---------------
        //
        // THE ORDER HERE IS WINDOWS', NOT A PREFERENCE. The obvious protocol is
        // identify, then authorize, then read. Windows will not allow it:
        // `ImpersonateNamedPipeClient` fails with ERROR_CANNOT_IMPERSONATE
        // (1368) -- "Unable to impersonate using a named pipe until data has
        // been read from that pipe" -- so the caller must speak before the
        // kernel will name it. Discovered by running this, not by reading about
        // it.
        //
        // What that costs, and why it is acceptable: the server reads a bounded
        // number of bytes from an unidentified caller into a buffer and does
        // nothing else with them. No parse result is acted on, no ledger entry
        // is made and no wallet is touched until the principal has been checked
        // below. Reading is not acting. The cap in `read_request` is what keeps
        // this from being a way to hold the only pipe instance open, and the
        // pipe's DACL is what keeps a stranger from reaching this line at all.
        let body = match with_io_deadline("request read", || Self::read_request(h))
            .and_then(|inner| inner)
        {
            Ok(b) => b,
            Err(e) => {
                // Includes the requester dying mid-send. Nothing was identified,
                // so `client` is None rather than a guess, and nothing is burnt.
                let refusal = Refusal::Malformed(format!("the request could not be read: {e}"));
                Self::reply_refusal(h, &refusal);
                return Ok(Served::Refused {
                    client: None,
                    refusal,
                });
            }
        };

        // ---- 2. who is asking, according to the kernel --------------------
        let client = match self.identify(h) {
            Ok(c) => c,
            Err(e) => {
                let refusal = Refusal::PrincipalUnknown(e.to_string());
                Self::reply_refusal(h, &refusal);
                return Ok(Served::Refused {
                    client: None,
                    refusal,
                });
            }
        };

        // ---- 3. may they ask ----------------------------------------------
        //
        // Still the FIRST decision taken about the request. The bytes are in a
        // buffer but nothing has been concluded from them.
        if !client.sid.same_principal(&self.authorized) {
            let refusal = Refusal::WrongPrincipal {
                saw: client.sid.to_sid_string(),
                expected: self.authorized.to_sid_string(),
            };
            Self::reply_refusal(h, &refusal);
            return Ok(Served::Refused {
                client: Some(client),
                refusal,
            });
        }
        let (terms, claimed) = match Terms::decode(&body) {
            Ok(t) => t,
            Err(e) => {
                let refusal = Refusal::Malformed(e);
                Self::reply_refusal(h, &refusal);
                return Ok(Served::Refused {
                    client: Some(client),
                    refusal,
                });
            }
        };
        let recomputed = terms.digest();
        if recomputed != claimed {
            let refusal = Refusal::TermsNotBound {
                claimed,
                recomputed,
            };
            Self::reply_refusal(h, &refusal);
            return Ok(Served::Refused {
                client: Some(client),
                refusal,
            });
        }

        // ---- 4. is it still live, and is it new ---------------------------
        if terms.expires_at_ms <= now_ms {
            let refusal = Refusal::Expired {
                expires_at_ms: terms.expires_at_ms,
                now_ms,
            };
            Self::reply_refusal(h, &refusal);
            return Ok(Served::Refused {
                client: Some(client),
                refusal,
            });
        }
        if ledger.has(&terms.nonce) {
            let refusal = Refusal::Replay {
                nonce: terms.nonce.clone(),
            };
            Self::reply_refusal(h, &refusal);
            return Ok(Served::Refused {
                client: Some(client),
                refusal,
            });
        }

        // ---- 5. burn FIRST, then authorize --------------------------------
        //
        // The ordering the module note argues for. A crash after this line and
        // before the next loses a signature, which is a retry. The other order
        // loses the record of a signature that exists, which is a double spend.
        ledger.burn(&terms.nonce)?;

        match authorize(&client, &terms) {
            Ok(authorization) => {
                let reply = format!(
                    "ok\ndigest={}\nnonce={}:{}\nauthorization={}\n\n",
                    recomputed,
                    terms.nonce.len(),
                    terms.nonce,
                    authorization
                );
                let _ = Self::write_all(h, reply.as_bytes());
                Ok(Served::Authorized {
                    client,
                    terms,
                    digest: recomputed,
                })
            }
            Err(e) => {
                // The nonce stays burnt. The wallet declining is still an
                // attempt, and re-offering the same nonce after a decline is
                // exactly the shape of a retry-until-it-works probe.
                let refusal = Refusal::AuthorizerDeclined(e);
                Self::reply_refusal(h, &refusal);
                Ok(Served::Refused {
                    client: Some(client),
                    refusal,
                })
            }
        }
    }

    /// Ask the kernel who is on the other end of this connection.
    fn identify(&self, h: HANDLE) -> io::Result<ClientIdentity> {
        // SAFETY: a live, connected server-end pipe handle.
        if unsafe { ImpersonateNamedPipeClient(h) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: this thread is impersonating, so it has a thread token.
        // `openasself = 1`: open using the process's own context rather than
        // the impersonated one, so a client with few rights cannot make this
        // fail and thereby choose which branch the server takes.
        let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
        let r = if opened == 0 {
            Err(io::Error::last_os_error())
        } else {
            let s = sid_from_token(token);
            // SAFETY: opened above, not used again.
            unsafe { CloseHandle(token) };
            s
        };
        // Revert before anything else happens on this thread, success or not.
        // A thread left impersonating would run the authorizer -- and touch the
        // wallet -- as the caller, which is the opposite of the point.
        // SAFETY: this thread was impersonating.
        let reverted = unsafe { RevertToSelf() };
        if reverted == 0 {
            // Unrecoverable: this thread's identity is not what it should be,
            // and no authorization may be produced on it.
            return Err(io::Error::other(
                "RevertToSelf failed after impersonating the caller; this thread's \
                 identity is no longer the signer's, so nothing will be authorized on it",
            ));
        }
        Ok(ClientIdentity { sid: r? })
    }

    fn reply_refusal(h: HANDLE, refusal: &Refusal) {
        let _ = Self::write_all(h, format!("refused\nreason={refusal}\n\n").as_bytes());
    }

    /// Write the whole reply, bounded. See `with_io_deadline`.
    ///
    /// A short refusal normally fits the pipe's buffer and returns at once; a
    /// client that has stopped reading can make even this block, and this is the
    /// signing boundary's reply path, so it gets the same deadline as the rest.
    fn write_all(h: HANDLE, bytes: &[u8]) -> io::Result<()> {
        with_io_deadline("reply write", || Self::write_all_blocking(h, bytes))?
    }

    fn write_all_blocking(h: HANDLE, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let mut wrote: u32 = 0;
            // SAFETY: live handle; `bytes` is a live slice.
            let ok = unsafe {
                windows_sys::Win32::Storage::FileSystem::WriteFile(
                    h,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    &mut wrote,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if wrote == 0 {
                return Err(io::Error::other("the pipe accepted no bytes"));
            }
            bytes = &bytes[wrote as usize..];
        }
        Ok(())
    }

    /// Read until the blank-line terminator, with a hard cap.
    ///
    /// The cap is not politeness. Without it a requester can hold the single
    /// pipe instance open forever by never sending the terminator, and since
    /// `MAX_INSTANCES` is one, that is the whole service.
    fn read_request(h: HANDLE) -> io::Result<String> {
        const CAP: usize = 8192;
        let mut all = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            let mut got: u32 = 0;
            // SAFETY: live handle; `buf` is a live array.
            let ok = unsafe {
                windows_sys::Win32::Storage::FileSystem::ReadFile(
                    h,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if got == 0 {
                break;
            }
            all.extend_from_slice(&buf[..got as usize]);
            if all.len() > CAP {
                return Err(io::Error::other(
                    "the request exceeded the size cap without terminating",
                ));
            }
            if all.windows(2).any(|w| w == b"\n\n") {
                break;
            }
        }
        String::from_utf8(all).map_err(|_| io::Error::other("the request was not UTF-8"))
    }
}

// =====================================================================
// THE REQUESTER SIDE
// =====================================================================

/// Connect to a signing server and ask for one authorization.
///
/// Returns the raw reply. The caller must check that the reply's `digest`
/// matches the terms it sent: a reply is only evidence about the request it
/// names.
pub fn request_authorization(pipe_name: &str, terms: &Terms) -> io::Result<String> {
    let wname = wide(pipe_name);
    // SAFETY: NUL-terminated name; no security attributes needed on the client
    // end, which is granted or refused by the pipe's own DACL.
    let h = unsafe {
        windows_sys::Win32::Storage::FileSystem::CreateFileW(
            wname.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh valid handle, owned from here.
    let owned = unsafe { OwnedHandle::from_raw_handle(h as _) };
    let mut f = std::fs::File::from(owned);
    f.write_all(terms.encode().as_bytes())?;
    f.flush()?;
    let mut reply = String::new();
    // A refusal is a reply, not an error: the server answers and disconnects.
    let _ = f.read_to_string(&mut reply);
    Ok(reply)
}

#[cfg(test)]
#[path = "win_sign_ipc_tests.rs"]
mod tests;

impl SigningServer {
    /// What access the OS's own ACL evaluator grants `who` on this pipe.
    ///
    /// # Why this exists
    ///
    /// Every test in this module runs as one Windows account, so none of them
    /// can open a connection *as* a different non-privileged principal and watch
    /// the kernel refuse it. [`observed_dacl`](Self::observed_dacl) reads the ACEs
    /// back off the handle, which proves what was *written*; it does not prove
    /// what the kernel would *decide*.
    ///
    /// `GetEffectiveRightsFromAclW` asks Windows to evaluate its own DACL against
    /// a named principal and report the resulting access mask. It needs no token
    /// for that principal, so a single-account test can ask "what would a third
    /// account get here?" and have the OS answer rather than infer it from a SID
    /// comparison in our own code.
    ///
    /// This is still **not** a live cross-account connection: it evaluates the
    /// ACL, not `CreateFile` on a pipe. What it removes is the possibility that
    /// the DACL grants more than intended — which was the untested half.
    pub fn effective_rights_for(&self, who: &Sid) -> io::Result<u32> {
        use windows_sys::Win32::Security::Authorization::{
            GetEffectiveRightsFromAclW, GetSecurityInfo, SE_KERNEL_OBJECT, TRUSTEE_IS_SID,
            TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        };
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut psd: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: the handle is live; the call allocates `psd`, freed below.
        let rc = unsafe {
            GetSecurityInfo(
                self.pipe.as_raw_handle() as HANDLE,
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut pdacl,
                std::ptr::null_mut(),
                &mut psd,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        if pdacl.is_null() {
            // SAFETY: psd came from GetSecurityInfo.
            unsafe { windows_sys::Win32::Foundation::LocalFree(psd) };
            // A null DACL grants everyone everything. Saying so loudly rather
            // than returning 0, which would read as "denied".
            return Err(io::Error::other(
                "the pipe has a NULL dacl, which grants every principal full access",
            ));
        }

        let mut sid = who.bytes.clone();
        let mut trustee = TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.as_mut_ptr() as *mut u16,
        };
        let mut rights: u32 = 0;
        // SAFETY: pdacl points into psd, which is live until LocalFree below;
        // `sid` outlives the call.
        let rc = unsafe { GetEffectiveRightsFromAclW(pdacl, &mut trustee, &mut rights) };
        // SAFETY: psd came from GetSecurityInfo and is freed exactly once.
        unsafe { windows_sys::Win32::Foundation::LocalFree(psd) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(rights)
    }
}
