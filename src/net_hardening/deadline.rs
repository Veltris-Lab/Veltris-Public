//! Absolute deadlines for an admitted inbound connection (M-3).
//!
//! A socket read timeout bounds one `read` call, and a client that sends a byte
//! before each one expires keeps a connection — and the connection slot it
//! holds — forever. These deadlines are measured on the monotonic clock from
//! fixed points, so partial progress never moves them:
//!
//! - **first frame** — the first request must arrive complete within
//!   [`HardeningLimits::handshake_timeout`] of the accept;
//! - **idle** — each later request must arrive complete within
//!   [`HardeningLimits::idle_timeout`] of the previous answer being written;
//! - **session** — nothing may run past [`HardeningLimits::max_session`] from
//!   the accept, reads or writes, however busy the client keeps it.
//!
//! The per-I/O timeout still bounds each call, clipped to whichever deadline is
//! nearer. Frames, messages and their encodings are untouched: this changes only
//! how long a server waits.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use super::{ConnectionGuard, HardeningLimits};

/// Which deadline closed a connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Expiry {
    /// The first request did not arrive complete in time.
    FirstFrame,
    /// A later request did not arrive complete in time.
    Idle,
    /// The session reached its maximum lifetime.
    Session,
}

/// The deadlines of one admitted inbound connection.
///
/// NOT `Copy`, SINCE CYCLE 17, and the reason is [`InboundDeadlines::tripped`]:
/// a terminal reason recorded in one copy would be invisible in another, which
/// is the opposite of what recording it is for. The one holder of this type
/// keeps it in a local and borrows it; nothing copied it.
#[derive(Debug)]
pub struct InboundDeadlines {
    accepted: Instant,
    answered: Option<Instant>,
    first_frame: Duration,
    idle: Duration,
    session: Duration,
    io: Duration,
    /// WHICH DEADLINE ENDED AN I/O, RECORDED WHEN IT ENDED IT.
    ///
    /// WHY THIS EXISTS (cycle 17, Priority 5: "the slow-drip relay timeout
    /// attribution. Preserve per-connection terminal reasons and deadline
    /// state").
    ///
    /// `expired()` used to answer by asking the monotonic clock whether the
    /// deadline had passed -- AFTER the read had already returned. That is a
    /// different clock from the one that ended the read. A socket's
    /// `SO_RCVTIMEO` is serviced on the system timer; `Instant` is QPC. They
    /// agree to within a tick, not exactly, and the socket's can fire FIRST.
    ///
    /// MEASURED, 2026-12-04, 40 runs of the slow-drip fixture: every run ended
    /// with `ErrorKind::TimedOut`, and TWO of them returned 48.3 and 63.4
    /// MICROSECONDS BEFORE the monotonic deadline. In those two, `expired()`
    /// answered `None` -- so `note_timeout` recorded a bare `Offence::Timeout`
    /// and never called `note_handshake_timeout`, and the test asserting the
    /// terminal reason failed with `left: None, right: Some(FirstFrame)`. That
    /// is the intermittent failure the project has been carrying, and it is
    /// also why Codex found the relay trace "did not capture the Cycle 15
    /// failure": a first-frame timeout that lands in that window is not
    /// recorded as one.
    ///
    /// THE FIX IS NOT A TOLERANCE. Widening a window would hide the defect in
    /// the counters while leaving it in the attribution. The decision is now
    /// recorded at the moment it is made -- a read whose timeout was clipped
    /// to the deadline, and which then timed out, WAS ended by that deadline,
    /// and no later reading of any clock can be more authoritative than that.
    ///
    /// First one wins: the terminal reason is the deadline that ended the
    /// first thing it ended.
    tripped: std::cell::Cell<Option<Expiry>>,
}

/// A deadline no less than one second, and never so far ahead that adding it to
/// an `Instant` could overflow: a configured 0 cannot close every connection at
/// once, and a huge value is clipped by the session lifetime anyway.
fn sane(d: Duration) -> Duration {
    d.clamp(Duration::from_secs(1), Duration::from_secs(365 * 24 * 3600))
}

impl InboundDeadlines {
    /// Deadlines from `limits`, starting now (the accept).
    pub fn new(limits: &HardeningLimits, io: Duration) -> InboundDeadlines {
        InboundDeadlines {
            accepted: Instant::now(),
            answered: None,
            first_frame: sane(limits.handshake_timeout),
            idle: sane(limits.idle_timeout),
            session: sane(limits.max_session),
            io: sane(io),
            tripped: std::cell::Cell::new(None),
        }
    }

    /// Deadlines from the connection's hardening context, or the defaults for a
    /// listener bound without one.
    pub fn for_connection(guard: Option<&ConnectionGuard>, io: Duration) -> InboundDeadlines {
        match guard {
            Some(g) => InboundDeadlines::new(g.hardening().limits(), io),
            None => InboundDeadlines::new(&HardeningLimits::default(), io),
        }
    }

    fn session_end(&self) -> Instant {
        self.accepted + self.session
    }

    /// When the next request must be complete, and which deadline that is.
    pub fn read_deadline(&self) -> (Instant, Expiry) {
        let turn = match self.answered {
            None => (self.accepted + self.first_frame, Expiry::FirstFrame),
            Some(t) => (t + self.idle, Expiry::Idle),
        };
        if turn.0 <= self.session_end() {
            turn
        } else {
            (self.session_end(), Expiry::Session)
        }
    }

    /// An answer was written in full: the client's next request is now due.
    pub fn answered(&mut self) {
        self.answered = Some(Instant::now());
    }

    /// Record that `which` ended an I/O. See [`InboundDeadlines::tripped`].
    fn trip(&self, which: Expiry) {
        if self.tripped.get().is_none() {
            self.tripped.set(Some(which));
        }
    }

    /// The deadline that was RECORDED as ending an I/O, or `None` -- without
    /// consulting any clock.
    ///
    /// This is the fact [`InboundDeadlines::expired`] reports when there is
    /// one, and it is separate so a test can assert that the reason was
    /// recorded rather than re-derived. The difference is invisible in
    /// `expired`'s answer and is the whole of the defect.
    pub fn recorded_expiry(&self) -> Option<Expiry> {
        self.tripped.get()
    }

    /// The deadline that has passed, if any — which distinguishes a deadline
    /// from an ordinary per-I/O timeout.
    ///
    /// THE RECORDED REASON FIRST. The clock is consulted only when nothing has
    /// been recorded, which is the case for a caller that asks before any I/O
    /// -- and for the session deadline, which bounds writes and is checked
    /// without a read having happened. See [`InboundDeadlines::tripped`] for
    /// why the clock alone was wrong.
    pub fn expired(&self) -> Option<Expiry> {
        if let Some(which) = self.tripped.get() {
            return Some(which);
        }
        let (at, which) = self.read_deadline();
        (Instant::now() >= at).then_some(which)
    }

    /// Record a timed-out connection against its hardening context: the
    /// existing timeout offence, and the first-frame or idle counter.
    pub fn note_timeout(&self, guard: Option<&ConnectionGuard>) {
        let Some(g) = guard else {
            return;
        };
        g.note(super::Offence::Timeout);
        match self.expired() {
            Some(Expiry::FirstFrame) => g.hardening().counters().note_handshake_timeout(),
            Some(Expiry::Idle) => g.hardening().counters().note_idle_timeout(),
            Some(Expiry::Session) | None => {}
        }
    }

    /// `stream`, with every read held to the read deadline and every write to
    /// the session lifetime.
    pub fn io<'a>(&'a self, stream: &'a mut TcpStream) -> DeadlineIo<'a> {
        DeadlineIo {
            deadlines: self,
            stream,
        }
    }
}

/// A stream whose reads and writes cannot outlast the connection's deadlines.
pub struct DeadlineIo<'a> {
    deadlines: &'a InboundDeadlines,
    stream: &'a mut TcpStream,
}

fn left_until(at: Instant) -> io::Result<Duration> {
    let left = at.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "connection deadline",
        ))
    } else {
        Ok(left)
    }
}

/// Did this I/O end because its timeout elapsed?
///
/// BOTH KINDS, because the platforms disagree about which one a socket with a
/// receive timeout reports: Windows raises `WSAETIMEDOUT`, which maps to
/// `TimedOut`; a non-blocking socket elsewhere reports `WouldBlock`. Reading
/// only one of them would make the attribution correct on one platform and
/// silently absent on the other.
fn timed_out<T>(r: &io::Result<T>) -> bool {
    matches!(r, Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock))
}

impl Read for DeadlineIo<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (at, which) = self.deadlines.read_deadline();
        let left = match left_until(at) {
            Ok(left) => left,
            Err(e) => {
                // The deadline was already past when this read was asked for.
                self.deadlines.trip(which);
                return Err(e);
            }
        };
        let cap = self.deadlines.io;
        self.stream.set_read_timeout(Some(left.min(cap)))?;
        let r = self.stream.read(buf);
        // THE ATTRIBUTION, MADE WHERE IT IS KNOWN. `left < cap` means this
        // read's timeout was CLIPPED TO THE DEADLINE rather than bounded by
        // the per-I/O limit -- so a timeout here is that deadline and nothing
        // else, whatever a clock read a moment later would say. When
        // `left >= cap` the per-I/O timeout is what elapsed and nothing is
        // recorded, which is the distinction `expired` exists to make.
        if left < cap && timed_out(&r) {
            self.deadlines.trip(which);
        }
        r
    }
}

impl Write for DeadlineIo<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let left = match left_until(self.deadlines.session_end()) {
            Ok(left) => left,
            Err(e) => {
                self.deadlines.trip(Expiry::Session);
                return Err(e);
            }
        };
        let cap = self.deadlines.io;
        self.stream.set_write_timeout(Some(left.min(cap)))?;
        let r = self.stream.write(buf);
        // The same rule for the write side, whose only deadline is the session
        // lifetime: a write clipped to it that then times out WAS ended by it.
        if left < cap && timed_out(&r) {
            self.deadlines.trip(Expiry::Session);
        }
        r
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}
