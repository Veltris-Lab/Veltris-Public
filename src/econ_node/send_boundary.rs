//! THE AUTHENTICATED SEND BOUNDARY -- the listener (M-14 item 1).
//!
//! [`send_attribution`](super::send_attribution) decides who may have a request
//! signed. Until this module existed, nothing ever asked it: `peer_credentials`
//! read from a `UnixStream` that no part of the node ever created, so the
//! inverted attribution rule was correct code with no caller and **no
//! `SO_PEERCRED` handshake had ever been exercised end to end**. This is that
//! caller.
//!
//! # What it is
//!
//! A Unix-domain socket, a directory that gates who can reach it, and an accept
//! loop that asks the kernel who connected *before reading a single byte from
//! them*, hands that to `authorize`, and refuses or proceeds.
//!
//! # Why Unix credentials are a boundary where a Windows account was not
//!
//! `CYCLE-18-SIGNING-TRUST.md` §1 rests on one measurement: `w137`, where a
//! same-account process opened the node with `PROCESS_ALL_ACCESS`. That is a
//! statement about **two processes of one account**, and it is why no secret,
//! pipe ACL or challenge-response held inside that account can be
//! authentication.
//!
//! This module does not try to solve that problem. It relies on the thing that
//! makes it a different problem: here the node runs as **a different uid** from
//! the participant, so the participant's processes cannot read the node's memory
//! at all, and the credentials the kernel reports for a connection cannot be
//! influenced by the party connecting. That is cycle 18's Model 1, and on Unix
//! its first prerequisite -- "a second principal the node runs as" -- is an
//! ordinary service account created by the package installer, not a privileged
//! account this process creates. **This process still creates no account.**
//!
//! # What it does not establish, said plainly
//!
//! - Not *which program* runs under an authorized account. Unix credentials name
//!   an account and a process, never an image. An authorized uid running any
//!   binary is authorized.
//! - Not a per-transaction human confirmation. Cycle 17's operator decision 2 --
//!   the confirmation surface -- is **still open**, and with it open, any process
//!   running as an allow-listed account can have a request signed. That is the
//!   same shape as an unlocked wallet in every other node implementation, and it
//!   is why wallet encryption remains the thing standing between a compromised
//!   participant account and the key.
//! - Nothing about independent review. Prerequisite 4 of both cycle documents is
//!   a human reading this, and it has not happened.
//!
//! # The two denial-of-service shapes, closed here
//!
//! A signing boundary that can be held open by a peer is a signing boundary that
//! can be denied to its owner. Both directions are bounded:
//!
//! - **The read is bounded in bytes and in time.** [`MAX_REQUEST_BYTES`] and
//!   [`PEER_TIMEOUT`]. An over-long request is REFUSED, never truncated:
//!   truncating would change the request, and a changed request that still
//!   parses is worse than no request.
//! - **The reply cannot block.** The same timeout is set for sending, so a peer
//!   that connects, is refused, and never reads its refusal does not hold the
//!   accept loop.
//!
//! # Where the gate still is
//!
//! [`Boundary::bind`] refuses to create anything at all unless the policy is
//! enabled, and a policy cannot be enabled while `PARTICIPANT_SIGNING_ACCEPTED`
//! is `false`. In a shipping build there is no socket to connect to.

#![cfg(unix)]

use std::io::{Read, Write};
// `FileTypeExt` is what makes `is_socket` exist. Without it this file compiles
// on Windows -- where the whole module is `cfg`-ed out -- and fails on the only
// platform it runs on.
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::send_attribution::{
    Authorized, Principal, Refusal, SigningPolicy, authorize, peer_credentials,
};

/// The largest request the boundary will read. A send request is a few hundred
/// bytes; this is generous by a factor of twenty and still small enough that a
/// thousand of them cannot matter.
pub(crate) const MAX_REQUEST_BYTES: usize = 8 * 1024;

/// How long the boundary waits for a peer, in either direction, before giving up
/// on it. Applies to the read of the request and to the write of the answer.
pub(crate) const PEER_TIMEOUT: Duration = Duration::from_secs(5);

/// Mode for the directory holding the socket: owner rwx, group x, others
/// nothing.
///
/// **The directory is the access control, not the socket.** `0o710` lets a
/// member of the group traverse into the directory to reach the socket while
/// being unable to list it, create in it, or remove anything from it. The
/// installer puts the participant's account in that group; nothing here does.
pub(crate) const DIR_MODE: u32 = 0o710;

/// Mode for the socket itself: owner rw, group rw, others nothing.
///
/// `connect(2)` on a Unix socket requires write permission on the socket file,
/// so the group needs `w`. `others` gets nothing, which is the second of the two
/// gates.
pub(crate) const SOCKET_MODE: u32 = 0o660;

/// Why the boundary turned a connection away. Distinct from
/// [`Refusal`] because some of these happen before there is anything to
/// authorize.
#[derive(Debug)]
pub(crate) enum BoundaryError {
    /// `authorize` said no. Carries its reason unchanged.
    Refused(Refusal),
    /// The kernel would not name the peer. **Never treated as unattributed.**
    CredentialsUnavailable(std::io::Error),
    /// The peer sent more than [`MAX_REQUEST_BYTES`], or stopped sending, or
    /// said nothing within [`PEER_TIMEOUT`].
    BadRequest(String),
    /// Something failed at the socket layer.
    Io(std::io::Error),
}

impl std::fmt::Display for BoundaryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BoundaryError::Refused(r) => write!(f, "{r}"),
            BoundaryError::CredentialsUnavailable(e) => write!(
                f,
                "the kernel did not report this peer's credentials, so the \
                 account that connected is unknown and the request is refused: {e}"
            ),
            BoundaryError::BadRequest(why) => write!(f, "the request was not read: {why}"),
            BoundaryError::Io(e) => write!(f, "the send boundary failed: {e}"),
        }
    }
}

/// An authorized request, and the proof that authorized it.
#[derive(Debug)]
pub(crate) struct BoundaryRequest {
    /// Unforgeable: the only way to hold one is for `authorize` to have returned
    /// it.
    pub(crate) authority: Authorized,
    /// Exactly the bytes the peer sent, never truncated to fit.
    pub(crate) bytes: Vec<u8>,
}

/// The listening boundary.
///
pub(crate) struct Boundary {
    listener: UnixListener,
    policy: SigningPolicy,
    path: PathBuf,
}

/// WRITTEN OUT RATHER THAN DERIVED, and that is the whole reason this impl
/// exists.
///
/// `#[derive(Debug)]` here would print `policy`, and `SigningPolicy` holds the
/// allow-list. A panic message, an `expect`, or a log line that formats a
/// `Boundary` would then publish which accounts may spend -- an operator's
/// configuration, in a place nobody chose to put it. This prints the endpoint
/// and whether the policy is on, which is what a reader of a failure actually
/// needs.
impl std::fmt::Debug for Boundary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Boundary")
            .field("path", &self.path)
            .field("enabled", &self.policy.is_enabled())
            .finish_non_exhaustive()
    }
}

impl Boundary {
    /// Bind the socket, having first made the directory that gates it.
    ///
    /// Refuses outright when the policy cannot authorize anything: there is no
    /// reason to create an endpoint whose every answer would be a refusal, and
    /// an endpoint that exists invites a participant to believe it works.
    pub(crate) fn bind(socket_path: &Path, policy: SigningPolicy) -> Result<Self, BoundaryError> {
        if !policy.is_enabled() {
            return Err(BoundaryError::Refused(Refusal::NotEnabled));
        }
        // AND THE ALLOW-LIST MUST NOT NAME THIS NODE'S OWN ACCOUNT.
        //
        // `win_sign_ipc::create` has refused this on Windows since cycle 28 and
        // the Unix side did not, which made the lenient side the one that
        // mattered. Two things break when the requester is the node's own
        // account:
        //
        // 1. THE CONFIRMATION. The code is shown on the node's controlling
        //    terminal. A process on the same account can read that terminal, so
        //    it can read the code and answer its own request -- and the
        //    per-transaction confirmation, which exists so that holding an
        //    authenticated socket is not the same as approving a transfer,
        //    becomes a formality that the requester performs on itself.
        // 2. THE SEPARATION ITSELF. The boundary's whole claim is that the
        //    account that asks and the account that holds the key are different.
        //    A list naming one account twice is not a separation, and a node
        //    that accepted it would be publishing a guarantee it does not have.
        //
        // Checked at BIND, where the operator is starting the node and can read
        // the answer, rather than at the first request, by which time the node
        // has been running and the endpoint has been inviting requests.
        let own = Self::own_principal();
        if policy.names(&own) {
            return Err(BoundaryError::Refused(Refusal::OwnAccountAuthorized {
                principal: own,
            }));
        }
        Self::bind_inner(socket_path, policy)
    }

    /// Everything `bind` does AFTER its two policy checks.
    ///
    /// Split out so `bind_unchecked` can skip exactly one check and nothing
    /// else. It repeats the `is_enabled` check deliberately: a test-only door
    /// that also let a disabled policy through would be two exemptions wearing
    /// one name.
    fn bind_inner(socket_path: &Path, policy: SigningPolicy) -> Result<Self, BoundaryError> {
        if !policy.is_enabled() {
            return Err(BoundaryError::Refused(Refusal::NotEnabled));
        }

        let dir = socket_path.parent().ok_or_else(|| {
            BoundaryError::BadRequest("the socket path has no parent directory".to_string())
        })?;
        std::fs::create_dir_all(dir).map_err(BoundaryError::Io)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(DIR_MODE))
            .map_err(BoundaryError::Io)?;

        Self::clear_stale(socket_path)?;

        let listener = UnixListener::bind(socket_path).map_err(BoundaryError::Io)?;
        // SET AFTER BIND, because bind creates the file. The window between the
        // two is why the directory mode is the primary gate: for the instant the
        // socket carries the process umask, the directory above it already
        // refuses everyone who is not the owner or in the group.
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(SOCKET_MODE))
            .map_err(BoundaryError::Io)?;

        Ok(Boundary {
            listener,
            policy,
            path: socket_path.to_path_buf(),
        })
    }

    /// The account this process runs as, as the allow-list would spell it.
    ///
    /// `getuid` and not `geteuid`: the allow-list is written by an operator
    /// about accounts, and the real uid is the account the node was started as.
    /// A node running setuid is not a configuration this boundary supports and
    /// comparing against the effective id would quietly accept one.
    fn own_principal() -> Principal {
        // SAFETY: `getuid` takes no arguments, reads process state the kernel
        // owns, and cannot fail.
        Principal::Uid(unsafe { libc::getuid() })
    }

    /// [`Boundary::bind`] without the "not your own account" check.
    ///
    /// **Test-only, and it cannot establish the thing the check is about.**
    /// Every control in this file runs as ONE account, so the only way to
    /// exercise the ACCEPTING path at all is to authorize the account the test
    /// is already running as -- which `bind` refuses on purpose. This exists so
    /// the handshake, the deadlines, the byte cap and the refusal paths can be
    /// tested, and the check it skips is itself tested in SB011.
    ///
    /// The same reasoning, and the same shape, as
    /// `win_sign_ipc::SigningServer::create_unchecked`. What a green run of the
    /// controls that use it does NOT show is that a genuinely different account
    /// is admitted and a third refused; that needs two accounts and is measured
    /// in the end-to-end job, not here.
    #[cfg(test)]
    pub(crate) fn bind_unchecked(
        socket_path: &Path,
        policy: SigningPolicy,
    ) -> Result<Self, BoundaryError> {
        Self::bind_inner(socket_path, policy)
    }

    /// Remove a socket file left behind by a dead node -- and REFUSE if it is
    /// alive.
    ///
    /// Deleting unconditionally is the easy version and it is wrong: it would let
    /// a second node silently take the endpoint of a running one, which is how a
    /// request ends up answered by whichever process bound last. The live case is
    /// an error, loudly.
    fn clear_stale(socket_path: &Path) -> Result<(), BoundaryError> {
        let meta = match std::fs::symlink_metadata(socket_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(BoundaryError::Io(e)),
        };
        if !meta.file_type().is_socket() {
            // NOT removed. Something that is not a socket at this path is
            // something this module did not put there, and deleting a file
            // because it is in the way is how data is lost.
            return Err(BoundaryError::BadRequest(format!(
                "{} exists and is not a socket; refusing to remove it",
                socket_path.display()
            )));
        }
        match UnixStream::connect(socket_path) {
            Ok(_) => Err(BoundaryError::BadRequest(format!(
                "{} is already being served by a live listener; refusing to \
                 take its place",
                socket_path.display()
            ))),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                std::fs::remove_file(socket_path).map_err(BoundaryError::Io)
            }
            Err(e) => Err(BoundaryError::Io(e)),
        }
    }

    /// The socket this boundary is listening on.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Accept one connection and decide it.
    ///
    /// **The order of the first two steps is the security property.** The
    /// kernel is asked who connected before the peer is read from, so
    /// identification never depends on the peer having spoken. On Windows the
    /// kernel will not name a caller until it has spoken, which is why
    /// `win_sign_ipc` needs a bounded read *before* identification; here the
    /// bound exists only to stop a peer wasting the boundary's time, not to
    /// reach its name.
    pub(crate) fn accept_one(&self) -> Result<BoundaryRequest, BoundaryError> {
        let (stream, _) = self.listener.accept().map_err(BoundaryError::Io)?;
        self.decide(stream)
    }

    /// The decision for one accepted connection. Split out so the controls can
    /// drive it with a socket pair.
    pub(crate) fn decide(&self, mut stream: UnixStream) -> Result<BoundaryRequest, BoundaryError> {
        // Deadlines first, so no step below can block for ever.
        stream
            .set_read_timeout(Some(PEER_TIMEOUT))
            .map_err(BoundaryError::Io)?;
        stream
            .set_write_timeout(Some(PEER_TIMEOUT))
            .map_err(BoundaryError::Io)?;

        // STEP 1: who is this? Before any read.
        let attribution = match peer_credentials(&stream) {
            Ok(a) => a,
            Err(e) => {
                let err = BoundaryError::CredentialsUnavailable(e);
                Self::answer(&mut stream, &err);
                return Err(err);
            }
        };

        // STEP 2: may they? Before any read.
        let authority = match authorize(attribution, &self.policy) {
            Ok(a) => a,
            Err(r) => {
                let err = BoundaryError::Refused(r);
                Self::answer(&mut stream, &err);
                return Err(err);
            }
        };

        // STEP 3: and only now, the request itself.
        let bytes = match Self::read_bounded(&mut stream) {
            Ok(b) => b,
            Err(err) => {
                Self::answer(&mut stream, &err);
                return Err(err);
            }
        };

        Ok(BoundaryRequest { authority, bytes })
    }

    /// Read at most [`MAX_REQUEST_BYTES`], and refuse anything longer.
    ///
    /// The cap is enforced by reading one byte past it and refusing if that byte
    /// exists. Reading exactly the cap and stopping would silently truncate, and
    /// a truncated request that still parses is a different request than the one
    /// the participant sent.
    fn read_bounded(stream: &mut UnixStream) -> Result<Vec<u8>, BoundaryError> {
        let mut buf = Vec::with_capacity(1024);
        let mut limited = stream.take((MAX_REQUEST_BYTES + 1) as u64);
        match limited.read_to_end(&mut buf) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(BoundaryError::BadRequest(format!(
                    "the peer sent nothing for {}s",
                    PEER_TIMEOUT.as_secs()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                return Err(BoundaryError::BadRequest(format!(
                    "the peer sent nothing for {}s",
                    PEER_TIMEOUT.as_secs()
                )));
            }
            Err(e) => return Err(BoundaryError::Io(e)),
        }
        if buf.len() > MAX_REQUEST_BYTES {
            return Err(BoundaryError::BadRequest(format!(
                "the request is longer than the {MAX_REQUEST_BYTES} byte limit and \
                 was REFUSED rather than truncated"
            )));
        }
        if buf.is_empty() {
            return Err(BoundaryError::BadRequest(
                "the peer connected and closed without sending a request".to_string(),
            ));
        }
        Ok(buf)
    }

    /// Tell the peer why, on a best-effort basis, and never wait on them.
    ///
    /// The write has a deadline and its result is deliberately discarded: a peer
    /// that will not read its own refusal is not the boundary's problem, and
    /// making it one is the denial-of-service shape this closes.
    /// ONE WRITE, NOT SEVERAL FRAGMENTS.
    ///
    /// `writeln!` on a socket calls `write_all` once per formatting fragment, so
    /// a refusal went out as "refused: ", then the reason's literal parts, then
    /// the interpolated values. A client that issues a single `recv` -- which is
    /// the obvious thing to write, and what this file's own cross-account
    /// control did -- can return after only the first fragments have landed and
    /// show the operator
    ///
    ///     refused: the authenticated account (uid
    ///
    /// which names no account, no check and no remedy. That is worse than no
    /// message: it looks like a complete sentence.
    ///
    /// Formatting into a String first and writing it once does not make the
    /// stream atomic -- nothing can, and a correct client still reads to EOF --
    /// but it removes the common case where a half-written reason is a whole
    /// read. Discovered on hosted Linux by SB009, which is the only place a
    /// second account could connect.
    fn answer(stream: &mut UnixStream, err: &BoundaryError) {
        let message = format!("refused: {err}\n");
        let _ = stream.write_all(message.as_bytes());
        let _ = stream.flush();
        // Half-close: the boundary has nothing further to say on this
        // connection.
        let _ = stream.shutdown(std::net::Shutdown::Write);
        // DRAIN BEFORE CLOSE, OR THE REFUSAL NEVER ARRIVES.
        //
        // Steps 1 and 2 refuse before anything is read, so at this point the
        // peer's payload is still sitting unread in this socket's receive
        // queue. On Linux, closing an AF_UNIX stream socket that still holds
        // unread bytes marks the peer with ECONNRESET; the peer's pending read
        // then fails with "connection reset by peer" INSTEAD OF RETURNING THE
        // REFUSAL THAT WAS ALREADY WRITTEN. The second account is told nothing
        // at all, and the reason it was refused is destroyed by the close.
        // Observed on hosted Linux by SB009, which is the only control where a
        // genuinely separate account connects.
        //
        // This does not weaken "decide before reading". The decision is already
        // made and recorded above; these bytes reach no parser, no queue and no
        // signer -- they are read into a fixed buffer and discarded. The drain
        // is bounded in bytes by MAX_REQUEST_BYTES and in time by the read
        // deadline set at the top of `decide`, so a peer that sends for ever
        // cannot hold the boundary open.
        // AND THE DRAIN GETS ITS OWN, MUCH SHORTER DEADLINE.
        //
        // Without this line the drain inherits `PEER_TIMEOUT`, so a peer that
        // connects and says nothing is refused after 5s and then held for 5s
        // more while the drain waits for bytes that are never coming. That
        // DOUBLES what one silent connection costs the boundary -- the exact
        // denial-of-service shape the deadline exists to bound, reintroduced by
        // the fix for a different defect. SB007 measured it: "released by the
        // DEADLINE rather than by the peer eventually going away" failed on
        // hosted Linux the first time this drain shipped.
        //
        // DRAIN_TIMEOUT is short because of what the drain is for. The bytes
        // that cause the reset are the ones ALREADY in the receive queue when
        // the decision was made; this window exists only to cover the scheduling
        // gap between the peer's `send` and our `getsockopt`. A peer whose bytes
        // have still not arrived by then loses the race and gets a reset instead
        // of its reason, which is a worse message for that peer and no cost at
        // all to this node -- the right way round.
        const DRAIN_TIMEOUT: Duration = Duration::from_millis(250);
        let _ = stream.set_read_timeout(Some(DRAIN_TIMEOUT));
        let mut sink = [0u8; 1024];
        let mut discarded = 0usize;
        while discarded <= MAX_REQUEST_BYTES {
            match stream.read(&mut sink) {
                Ok(0) => break,
                Ok(n) => discarded += n,
                Err(_) => break,
            }
        }
    }
}

impl Drop for Boundary {
    /// Take the socket file away with the listener.
    ///
    /// A socket left behind is the stale file `clear_stale` then has to reason
    /// about on the next start. Removing it here means the usual case is the
    /// clean one.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::econ_node::send_attribution::{Attribution, Principal};

    fn scratch(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "veltris-sb-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        p
    }

    fn me() -> u32 {
        // SAFETY: `getuid` takes no arguments, reads process state the kernel
        // owns, and cannot fail.
        unsafe { libc::getuid() }
    }

    /// SB001 -- THE HANDSHAKE, END TO END, FOR THE FIRST TIME.
    ///
    /// Everything before this was a decision function with no caller. Here a real
    /// client connects to a real socket, the kernel reports real credentials, and
    /// the request arrives with an `Authorized` that only `authorize` could have
    /// produced.
    #[test]
    fn sb001_an_authorized_account_completes_the_handshake() {
        let dir = scratch("sb001");
        let sock = dir.join("send.sock");
        let policy = SigningPolicy::enabled_for_control(vec![Principal::Uid(me())]);
        let boundary = Boundary::bind_unchecked(&sock, policy).expect("the boundary binds");

        let client = std::thread::spawn({
            let sock = sock.clone();
            move || {
                let mut s = UnixStream::connect(&sock).expect("the client connects");
                s.write_all(b"{\"to\":\"pvltr1...\",\"amount\":1}")
                    .expect("the client sends its request");
                s.shutdown(std::net::Shutdown::Write).unwrap();
            }
        });

        let req = boundary.accept_one().expect("the request is authorized");
        client.join().unwrap();

        assert_eq!(
            req.authority.principal(),
            &Principal::Uid(me()),
            "the proof names the account the KERNEL reported"
        );
        assert!(
            req.authority.pid() > 0,
            "and the process it reported, for the audit record"
        );
        assert_eq!(
            req.bytes, b"{\"to\":\"pvltr1...\",\"amount\":1}",
            "and the request arrived byte for byte"
        );
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB002 -- AN UNAUTHORIZED ACCOUNT IS REFUSED BEFORE ITS REQUEST IS READ.
    ///
    /// The client writes nothing at all, and is still refused by name. That is
    /// the ordering property: identification does not depend on the peer having
    /// spoken, so a peer cannot earn a read by staying silent or lose one by
    /// being slow.
    ///
    /// The allow-list here holds a uid that is deliberately not ours, so the
    /// refusal is about the account rather than about the socket.
    #[test]
    fn sb002_an_unauthorized_account_is_refused_without_being_read() {
        let dir = scratch("sb002");
        let sock = dir.join("send.sock");
        let not_me = me().wrapping_add(1);
        let policy = SigningPolicy::enabled_for_control(vec![Principal::Uid(not_me)]);
        let boundary = Boundary::bind(&sock, policy).expect("the boundary binds");

        let client = std::thread::spawn({
            let sock = sock.clone();
            move || {
                let s = UnixStream::connect(&sock).expect("the client connects");
                // AND SAYS NOTHING. No request, ever.
                let mut answer = String::new();
                let mut s2 = s;
                let _ = s2.read_to_string(&mut answer);
                answer
            }
        });

        let err = boundary
            .accept_one()
            .expect_err("an unauthorized account is refused");
        let answer = client.join().unwrap();

        match err {
            BoundaryError::Refused(Refusal::PrincipalNotAuthorized {
                principal: Principal::Uid(u),
            }) => {
                assert_eq!(u, me(), "refused for being US, which is not on the list");
            }
            other => panic!("expected a principal refusal, got {other:?}"),
        }
        assert!(
            answer.contains("not in the authorized"),
            "and the peer is told which check failed. Got {answer:?}"
        );
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB003 -- A DISABLED POLICY CREATES NO ENDPOINT AT ALL.
    ///
    /// Not a socket that answers "no". No socket. A participant who finds
    /// nothing to connect to cannot mistake the boundary for something that is
    /// nearly working.
    #[test]
    fn sb003_a_disabled_policy_binds_nothing() {
        let dir = scratch("sb003");
        let sock = dir.join("send.sock");

        let off = SigningPolicy::from_config(false, vec![Principal::Uid(me())])
            .expect("a non-enabling configuration loads");
        let err = Boundary::bind(&sock, off).expect_err("and binds nothing");
        assert!(
            matches!(err, BoundaryError::Refused(Refusal::NotEnabled)),
            "refused for the policy being off, got {err:?}"
        );
        assert!(
            !sock.exists(),
            "NOTHING WAS CREATED. A socket here would be an invitation"
        );

        // AND THE SHIPPING GATE IS THE REASON A POLICY CANNOT BE ENABLED.
        assert!(
            SigningPolicy::from_config(true, vec![Principal::Uid(me())]).is_err(),
            "an enabling configuration is refused while PARTICIPANT_SIGNING_ACCEPTED \
             is false, so in a shipping build there is no socket to connect to"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB004 -- AN OVER-LONG REQUEST IS REFUSED, NOT TRUNCATED.
    ///
    /// The distinction matters: a truncated request that still parses is a
    /// different payment than the one that was sent.
    #[test]
    fn sb004_an_over_long_request_is_refused_rather_than_truncated() {
        let dir = scratch("sb004");
        let sock = dir.join("send.sock");
        let policy = SigningPolicy::enabled_for_control(vec![Principal::Uid(me())]);
        let boundary = Boundary::bind_unchecked(&sock, policy).expect("the boundary binds");

        let client = std::thread::spawn({
            let sock = sock.clone();
            move || {
                let mut s = UnixStream::connect(&sock).expect("the client connects");
                let big = vec![b'x'; MAX_REQUEST_BYTES + 64];
                let _ = s.write_all(&big);
                let _ = s.shutdown(std::net::Shutdown::Write);
            }
        });

        let err = boundary
            .accept_one()
            .expect_err("an over-long request is refused");
        let _ = client.join();
        match err {
            BoundaryError::BadRequest(why) => assert!(
                why.contains("REFUSED rather than truncated"),
                "the refusal says which it did. Got {why:?}"
            ),
            other => panic!("expected a bad-request refusal, got {other:?}"),
        }
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB005 -- A LIVE SOCKET IS NOT STOLEN; A DEAD ONE IS CLEARED.
    ///
    /// Both halves, because clearing unconditionally would let a second node
    /// take a running node's endpoint, and clearing nothing would make every
    /// restart after a crash fail.
    #[test]
    fn sb005_a_live_endpoint_is_refused_and_a_stale_one_is_reclaimed() {
        let dir = scratch("sb005");
        let sock = dir.join("send.sock");
        let policy = || SigningPolicy::enabled_for_control(vec![Principal::Uid(me())]);

        let first = Boundary::bind_unchecked(&sock, policy()).expect("the first boundary binds");
        let err = Boundary::bind_unchecked(&sock, policy())
            .expect_err("a second boundary does NOT take a live endpoint");
        match err {
            BoundaryError::BadRequest(why) => assert!(
                why.contains("live listener"),
                "refused for the endpoint being live. Got {why:?}"
            ),
            other => panic!("expected a live-endpoint refusal, got {other:?}"),
        }
        drop(first);

        // NOW THE STALE HALF, made the way a crash makes one: closing a
        // `UnixListener` releases the fd and leaves the filesystem entry behind.
        // That is exactly the state a node that died without unlinking leaves,
        // and it is why `clear_stale` cannot simply refuse when the file exists.
        let stale = dir.join("stale.sock");
        let dead = UnixListener::bind(&stale).expect("a listener binds");
        drop(dead);
        assert!(
            stale.exists(),
            "closing a listener leaves the socket file, which is the stale state"
        );
        assert!(
            UnixStream::connect(&stale).is_err(),
            "and nothing is serving it, which is what makes it stale rather than live"
        );

        let reclaimed =
            Boundary::bind_unchecked(&stale, policy()).expect("and a stale endpoint is reclaimed");
        assert_eq!(reclaimed.path(), stale.as_path());
        drop(reclaimed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB006 -- THE DIRECTORY IS THE GATE, AND BOTH MODES ARE WHAT WAS INTENDED.
    ///
    /// A mode is easy to write in a comment and easy to get wrong in code. This
    /// reads back what was actually applied.
    #[test]
    fn sb006_the_directory_and_socket_modes_are_applied() {
        let dir = scratch("sb006");
        let sock = dir.join("send.sock");
        let policy = SigningPolicy::enabled_for_control(vec![Principal::Uid(me())]);
        let boundary = Boundary::bind_unchecked(&sock, policy).expect("the boundary binds");

        let dmode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let smode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            dmode, DIR_MODE,
            "the directory gates access: owner rwx, group x, others nothing"
        );
        assert_eq!(
            smode, SOCKET_MODE,
            "and connect(2) needs write, so the group has rw and others have nothing"
        );
        assert_eq!(
            dmode & 0o007,
            0,
            "NOTHING for others on the directory, which is the gate that keeps \
             an unrelated account from reaching the socket at all"
        );
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB007 -- A SILENT PEER DOES NOT HOLD THE BOUNDARY.
    ///
    /// An authorized account that connects and says nothing is released by the
    /// read deadline rather than occupying the accept loop. The control is
    /// SB001: the same boundary, a peer that does speak, completes.
    #[test]
    fn sb007_a_silent_authorized_peer_is_released_by_the_deadline() {
        let dir = scratch("sb007");
        let sock = dir.join("send.sock");
        let policy = SigningPolicy::enabled_for_control(vec![Principal::Uid(me())]);
        let boundary = Boundary::bind_unchecked(&sock, policy).expect("the boundary binds");

        // Held open, deliberately, for longer than the deadline would allow if
        // the deadline did not work.
        let hold = std::thread::spawn({
            let sock = sock.clone();
            move || {
                let s = UnixStream::connect(&sock).expect("the client connects");
                std::thread::sleep(PEER_TIMEOUT + Duration::from_secs(2));
                drop(s);
            }
        });

        let started = std::time::Instant::now();
        let err = boundary
            .accept_one()
            .expect_err("a peer that says nothing is not served");
        let waited = started.elapsed();

        match err {
            BoundaryError::BadRequest(why) => assert!(
                why.contains("sent nothing"),
                "released for silence. Got {why:?}"
            ),
            other => panic!("expected a silence refusal, got {other:?}"),
        }
        assert!(
            waited < PEER_TIMEOUT + Duration::from_secs(2),
            "and it was released by the DEADLINE rather than by the peer \
             eventually going away: waited {waited:?}"
        );
        let _ = hold.join();
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB008 -- CREDENTIALS THE KERNEL WILL NOT GIVE ARE AN ERROR, NEVER
    /// "UNATTRIBUTED".
    ///
    /// The whole module exists because an absent check must not read as a benign
    /// state. `peer_credentials` is handed a socket with no peer at all.
    #[test]
    fn sb008_unavailable_credentials_are_an_error_not_a_default() {
        // A DESCRIPTOR THAT IS NOT A SOCKET AT ALL. Note what this test does
        // NOT use: a listening socket. On Linux `getsockopt(SO_PEERCRED)`
        // SUCCEEDS on a listening AF_UNIX socket and reports the listener's own
        // credentials, so a test built on one would assert an error that never
        // arrives -- and would quietly pass for the wrong reason if the call
        // ever started failing. `/dev/null` cannot be mistaken for a peer by any
        // kernel: the call returns ENOTSOCK.
        use std::os::unix::io::{FromRawFd, IntoRawFd};
        let null = std::fs::File::open("/dev/null").expect("/dev/null opens");
        // SAFETY: the fd is owned -- `into_raw_fd` transfers ownership out of
        // the `File` and the `UnixStream` below takes it, so it is closed
        // exactly once. The only operation performed on it is a `getsockopt`,
        // which reads an option and cannot act on a regular file.
        let not_a_socket = unsafe { UnixStream::from_raw_fd(null.into_raw_fd()) };

        let got = peer_credentials(&not_a_socket);
        assert!(
            got.is_err(),
            "a descriptor with no peer yields an ERROR. If this ever returned \
             Attribution::Unattributed, an unauthenticated request would be \
             indistinguishable from a request whose authentication failed -- \
             which is the defect this module was written to remove. Got {got:?}"
        );
        assert_ne!(
            got.ok(),
            Some(Attribution::Unattributed),
            "and specifically not the benign-looking value"
        );
        drop(not_a_socket);
    }

    /// SB009 -- A REAL SECOND ACCOUNT, ACROSS A REAL SOCKET, BOTH DIRECTIONS.
    ///
    /// **This is the measurement the cycle 18 and 19 documents said could not be
    /// made.** Both listed, as prerequisite 2, "a host on which the INVERTED
    /// queue attribution rule's refusal path can be exercised", and recorded
    /// that the owner's machine has one account available to these tests. A
    /// hosted Linux runner provisions a second one with `useradd` in seconds,
    /// which is why this is here and not in the owner's queue.
    ///
    /// It measures two things in one run, because either alone is misleading:
    ///
    /// 1. an authenticated account that is NOT on the allow-list is refused, and
    ///    refused for being that account rather than for anything about the
    ///    filesystem;
    /// 2. the SAME account, once it IS on the allow-list, completes the
    ///    handshake and its request arrives byte for byte.
    ///
    /// Without (2), (1) would also pass against a boundary that refuses
    /// everyone. Without (1), (2) would also pass against a boundary that
    /// refuses nobody.
    ///
    /// # Why the modes are loosened here, deliberately
    ///
    /// The directory mode is the filesystem gate and `SB006` is its control.
    /// This test is about the AUTHORIZATION decision, so the gate is opened to
    /// let the second account reach the socket at all -- otherwise the refusal
    /// would be `EACCES` from the kernel and would tell us nothing about
    /// `authorize`. Two properties, two controls; conflating them would leave
    /// the authorization path untested behind a permission error.
    #[test]
    #[ignore = "needs a provisioned second account named by VELTRIS_SB_SECOND_ACCOUNT"]
    fn sb009_a_second_account_is_refused_and_then_authorized_over_the_socket() {
        use crate::econ_node::send_attribution::Principal;

        let account = std::env::var("VELTRIS_SB_SECOND_ACCOUNT").expect(
            "VELTRIS_SB_SECOND_ACCOUNT must name a provisioned second account. \
             Without one this control establishes nothing, so it fails loudly \
             rather than skipping quietly",
        );
        assert!(
            !account.trim().is_empty(),
            "VELTRIS_SB_SECOND_ACCOUNT is set but empty"
        );

        let out = std::process::Command::new("id")
            .args(["-u", &account])
            .output()
            .expect("`id -u` runs");
        assert!(
            out.status.success(),
            "`id -u {account}` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let other_uid: u32 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .expect("`id -u` prints a uid");
        assert_ne!(
            other_uid,
            me(),
            "THE WHOLE POINT is that it is a different account. If this is our \
             own uid the test would pass while measuring nothing"
        );

        // A connect-as-that-account helper, STARTED rather than waited on: the
        // child has to be connecting while this thread is in `accept`, and
        // `Command::output()` would block until it finished. No threads are
        // involved, which keeps the ordering in one place.
        //
        // `python3` is present on every hosted Linux image; the alternative is a
        // second Rust binary, which would have to be built as that user.
        let connect_as = |sock: &Path, payload: &str| -> std::process::Child {
            // BUILT LINE BY LINE, because Python cares about indentation and a
            // Rust `\`-continuation silently eats the leading whitespace of the
            // next source line. A joined array is the one form where what the
            // interpreter receives is visible here.
            //
            // AND IT READS TO EOF. A single `recv` was the first version and it
            // returned after only the refusal's first formatting fragment, so
            // the control failed on hosted Linux reporting
            // `refused: the authenticated account (uid ` -- the boundary's
            // message was right and the client had read a third of it. `answer`
            // now writes once, and this reads until the peer is done; either
            // alone would leave the other free to truncate.
            let lines = [
                "import socket,sys".to_string(),
                "s=socket.socket(socket.AF_UNIX)".to_string(),
                format!(
                    "s.connect({:?})",
                    sock.to_str().expect("a utf-8 socket path")
                ),
                format!("s.sendall({payload:?}.encode())"),
                "s.shutdown(socket.SHUT_WR)".to_string(),
                "buf=b''".to_string(),
                "while True:".to_string(),
                "    c=s.recv(4096)".to_string(),
                "    if not c:".to_string(),
                "        break".to_string(),
                "    buf+=c".to_string(),
                "sys.stdout.write(buf.decode(errors='replace'))".to_string(),
            ];
            let script = lines.join("\n");
            std::process::Command::new("sudo")
                .args(["-n", "-u", account.as_str(), "python3", "-c", &script])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("sudo starts")
        };

        // Open the filesystem gate so the decision under test is the one that
        // answers. See the note in this test's documentation.
        let open_up = |dir: &Path, sock: &Path| {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711)).unwrap();
            std::fs::set_permissions(sock, std::fs::Permissions::from_mode(0o666)).unwrap();
        };

        // ---- (1) AUTHENTICATED, NOT AUTHORIZED ----
        let dir = scratch("sb009a");
        let sock = dir.join("send.sock");
        let boundary = Boundary::bind_unchecked(
            &sock,
            SigningPolicy::enabled_for_control(vec![Principal::Uid(me())]),
        )
        .expect("the boundary binds");
        open_up(&dir, &sock);

        let child = connect_as(&sock, "{\"refused\":true}");
        let err = boundary
            .accept_one()
            .expect_err("a second account that is not on the list is refused");
        let said = child.wait_with_output().expect("the child finishes");

        match err {
            BoundaryError::Refused(Refusal::PrincipalNotAuthorized {
                principal: Principal::Uid(u),
            }) => assert_eq!(
                u, other_uid,
                "THE KERNEL NAMED THE SECOND ACCOUNT. Not our uid, not zero, not \
                 a default: the uid of the process that actually connected"
            ),
            other => panic!(
                "expected a principal refusal naming uid {other_uid}, got {other:?}. \
                 stderr from the connecting account: {}",
                String::from_utf8_lossy(&said.stderr)
            ),
        }
        assert!(
            String::from_utf8_lossy(&said.stdout).contains("not in the authorized"),
            "and the second account is told which check failed. Got stdout {:?} \
             stderr {:?}",
            String::from_utf8_lossy(&said.stdout),
            String::from_utf8_lossy(&said.stderr)
        );
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);

        // ---- (2) THE SAME ACCOUNT, NOW AUTHORIZED ----
        // The control for (1). If this half did not pass, (1) would be
        // indistinguishable from a boundary that refuses everyone.
        let dir = scratch("sb009b");
        let sock = dir.join("send.sock");
        let boundary = Boundary::bind(
            &sock,
            SigningPolicy::enabled_for_control(vec![Principal::Uid(other_uid)]),
        )
        .expect("the boundary binds");
        open_up(&dir, &sock);

        let payload = "{\"to\":\"pvltr1second\",\"amount\":7}";
        let child = connect_as(&sock, payload);
        let req = boundary
            .accept_one()
            .expect("the authorized second account completes the handshake");
        let _ = child.wait_with_output();

        assert_eq!(
            req.authority.principal(),
            &Principal::Uid(other_uid),
            "the proof names the SECOND account, which is what a participant \
             spending from their own account looks like"
        );
        assert_eq!(
            req.bytes,
            payload.as_bytes(),
            "and their request crossed the boundary byte for byte"
        );
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);
    }
    // ===== SB010 =====
    /// AN UNAUTHORIZED PEER THAT SAYS NOTHING IS STILL RELEASED AT ONCE.
    ///
    /// This is the drain's own cost, measured where the drain actually runs.
    /// Steps 1 and 2 refuse before reading, so `answer` drains the payload it
    /// never read -- and if that drain ever inherits `PEER_TIMEOUT` again, one
    /// unauthorized silent connection costs this node five seconds instead of a
    /// quarter of one. SB007 measures the same property on the other path, where
    /// the read has already happened; this one measures it on the path the drain
    /// was added to, which SB007 cannot see.
    #[test]
    fn sb010_an_unauthorized_silent_peer_is_released_without_waiting() {
        let dir = scratch("sb010");
        let sock = dir.join("send.sock");
        // Authorizing nobody but a uid that is not ours, so the refusal comes
        // from `authorize` and not from an empty allow-list.
        let policy = SigningPolicy::enabled_for_control(vec![Principal::Uid(me() + 1)]);
        let boundary = Boundary::bind(&sock, policy).expect("the boundary binds");

        let hold = std::thread::spawn({
            let sock = sock.clone();
            move || {
                let s = UnixStream::connect(&sock).expect("the client connects");
                // Says nothing at all, and stays.
                std::thread::sleep(PEER_TIMEOUT + Duration::from_secs(2));
                drop(s);
            }
        });

        let started = std::time::Instant::now();
        let err = boundary
            .accept_one()
            .expect_err("an unauthorized peer is not served");
        let waited = started.elapsed();

        match err {
            BoundaryError::Refused(_) => {}
            other => panic!("expected an authorization refusal, got {other:?}"),
        }
        assert!(
            waited < Duration::from_secs(2),
            "the refusal came before anything was read, so nothing may be waited \
             for afterwards: waited {waited:?}. If this is about five seconds, the \
             drain is using the peer read deadline again."
        );
        let _ = hold.join();
        drop(boundary);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SB011 -- THE NODE'S OWN ACCOUNT MAY NOT BE ON THE LIST.
    ///
    /// The check that `bind_unchecked` skips, measured here so that skipping it
    /// elsewhere is a documented exemption rather than an absent rule.
    ///
    /// WHY IT MATTERS, and it is not abstract: the per-transaction confirmation
    /// code is shown on the node's controlling terminal. A process running as
    /// the node's own account can read that terminal. Authorize that account
    /// and the requester can read its own confirmation code and answer its own
    /// request -- so the confirmation, which exists exactly so that holding an
    /// authenticated socket is not the same as approving a transfer, becomes
    /// something the requester performs on itself. `win_sign_ipc::create` has
    /// refused the same configuration on Windows since cycle 28; until this
    /// check existed, the two platforms disagreed and the lenient one was the
    /// one that would ship.
    #[test]
    fn sb011_the_nodes_own_account_may_not_be_authorized() {
        let dir = scratch("sb011");
        let sock = dir.join("send.sock");

        let err = Boundary::bind(
            &sock,
            SigningPolicy::enabled_for_control(vec![Principal::Uid(me())]),
        )
        .expect_err("a policy naming this node's own account must not bind");
        match &err {
            BoundaryError::Refused(Refusal::OwnAccountAuthorized {
                principal: Principal::Uid(u),
            }) => assert_eq!(*u, me(), "and the refusal names the account it found"),
            other => panic!("expected an own-account refusal, got {other:?}"),
        }
        // THE OPERATOR IS TOLD WHAT TO DO ABOUT IT, not merely that it failed.
        let said = err.to_string();
        assert!(
            said.contains("Authorize a DIFFERENT account"),
            "the refusal must say what to change. Got: {said}"
        );

        // AND NO ENDPOINT WAS CREATED. A socket left behind would invite a
        // participant to connect to a boundary that refused to start.
        assert!(
            !sock.exists(),
            "a refused bind must leave no socket file behind"
        );

        // CONTROL: the same list with a DIFFERENT account binds. Without this,
        // SB011 would also pass against a `bind` that refused everything.
        let ok = Boundary::bind(
            &sock,
            SigningPolicy::enabled_for_control(vec![Principal::Uid(me().wrapping_add(1))]),
        )
        .expect("a policy naming another account binds");
        assert!(sock.exists(), "and that one does create its endpoint");
        drop(ok);

        // AND THE LIST IS REJECTED EVEN WHEN IT NAMES SOMEONE ELSE AS WELL:
        // one usable entry does not make the other one harmless.
        let both = SigningPolicy::enabled_for_control(vec![
            Principal::Uid(me().wrapping_add(1)),
            Principal::Uid(me()),
        ]);
        let sock2 = dir.join("send2.sock");
        assert!(
            matches!(
                Boundary::bind(&sock2, both),
                Err(BoundaryError::Refused(Refusal::OwnAccountAuthorized { .. }))
            ),
            "a list containing this account is refused whatever else it contains"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
