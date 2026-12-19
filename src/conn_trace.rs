//! Why a relay connection ended -- recorded, not inferred.
//!
//! CYCLE 16, PRIORITY 3. Codex held, correctly, that observing a connection
//! CLOSE does not establish that it closed because a handshake deadline
//! passed. `m3_slow_drip_clients_lose_their_relay_slots_and_an_honest_client_
//! _is_served` sees all four drippers evicted and then finds
//! `handshake_timeouts` below four, and no amount of staring at the counters
//! says which of the several terminal paths each connection actually took.
//!
//! So each one says so itself. For every admitted connection this records:
//!
//!   * its identity -- a monotonic number, its own local address, and the peer
//!   * that it was accepted, and that the worker was entered (two facts, not
//!     one: a connection can be accepted and never reach a worker)
//!   * how many frames it completed
//!   * the DEADLINE CATEGORY in force when it ended, from
//!     [`InboundDeadlines::expired`] -- first-frame, idle, session, or none
//!   * the TERMINAL REASON, by variant, not by class
//!   * the five relevant counters IMMEDIATELY BEFORE AND AFTER the terminal
//!     classification, so a counter that did NOT move is visible as such
//!
//! The last point is the one that matters here. A difference of zero across
//! the classification is the evidence; a snapshot taken at the end of the test
//! cannot distinguish "never incremented" from "incremented by another
//! connection".
//!
//! IT IS `cfg(test)` AND NOT A CARGO FEATURE. Cycle 12 found an experimental
//! admission ingress reachable in the SHIPPED client because a feature gate was
//! enabled in the release build; `cfg(test)` cannot be enabled by a release
//! profile. In a non-test build every item below is a zero-sized no-op and the
//! call sites in `tx_net.rs` compile away.
//!
//! IT CHANGES NO CONTROL FLOW. Nothing here decides anything; it only records.

/// How a connection's read loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum Terminal {
    /// The service was shutting down.
    ShutdownFlag,
    /// `read_tx_frame` refused an over-long frame.
    FrameOversized,
    /// `read_tx_frame` could not decode what arrived.
    FrameMalformed,
    /// `read_tx_frame` ran out of time with a frame incomplete.
    FramePartial,
    /// `read_tx_frame` reported a timeout as such.
    FrameTimeout,
    /// Any other read failure.
    FrameOther,
    /// The per-connection frame budget was spent.
    FrameLimit,
    /// The answer could not be written.
    WriteFailed,
}

#[cfg(test)]
pub(crate) use enabled::*;

#[cfg(not(test))]
pub(crate) use disabled::*;

#[cfg(test)]
mod enabled {
    use super::Terminal;

    /// The counters this cycle's open failures are about, in a fixed order.
    pub(crate) const COUNTER_NAMES: [&str; 5] = [
        "handshake_timeouts",
        "idle_timeouts",
        "peer_timeouts",
        "malformed_packets",
        "oversized_packets",
    ];

    use crate::net_hardening::{ConnectionGuard, Expiry, InboundDeadlines};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    /// One connection's life, as it was observed.
    #[derive(Clone, Debug)]
    pub(crate) struct Record {
        pub(crate) conn: u64,
        pub(crate) local: Option<SocketAddr>,
        pub(crate) peer: Option<SocketAddr>,
        pub(crate) entered_worker: bool,
        pub(crate) frames: u32,
        /// The deadline category in force at the end, as a word; `None` means
        /// no deadline had passed when the connection ended.
        pub(crate) expiry: Option<&'static str>,
        pub(crate) terminal: Option<Terminal>,
        /// The five of [`COUNTER_NAMES`], before the terminal classification.
        pub(crate) before: [u64; 5],
        /// The same five, after it.
        pub(crate) after: [u64; 5],
    }

    impl Record {
        /// What the terminal classification actually incremented.
        pub(crate) fn moved(&self) -> Vec<(&'static str, u64)> {
            COUNTER_NAMES
                .iter()
                .enumerate()
                .filter_map(|(i, n)| {
                    let d = self.after[i].saturating_sub(self.before[i]);
                    (d > 0).then_some((*n, d))
                })
                .collect()
        }
    }

    fn log() -> &'static Mutex<Vec<Record>> {
        static L: OnceLock<Mutex<Vec<Record>>> = OnceLock::new();
        L.get_or_init(|| Mutex::new(Vec::new()))
    }

    static ON: AtomicU64 = AtomicU64::new(0);
    static NEXT: AtomicU64 = AtomicU64::new(1);

    /// Recording is on while this is alive. Tests that do not hold one pay
    /// nothing but an atomic load per connection.
    pub(crate) struct Recording;

    impl Recording {
        pub(crate) fn start() -> Recording {
            ON.fetch_add(1, Ordering::SeqCst);
            Recording
        }
        /// Every record whose LOCAL address is `addr` -- which is how one
        /// test's connections are told from another's in a shared process.
        pub(crate) fn of(&self, addr: SocketAddr) -> Vec<Record> {
            log()
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .filter(|r| r.local == Some(addr))
                .cloned()
                .collect()
        }
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            ON.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn counters(guard: Option<&ConnectionGuard>) -> [u64; 5] {
        let Some(g) = guard else {
            return [0; 5];
        };
        let s = g.hardening().counters().snapshot();
        [
            s.handshake_timeouts,
            s.idle_timeouts,
            s.peer_timeouts,
            s.malformed_packets,
            s.oversized_packets,
        ]
    }

    /// The trace of one connection. Dropping it files the record.
    pub(crate) struct Conn(Option<Record>);

    impl Conn {
        pub(crate) fn accepted(local: Option<SocketAddr>, peer: Option<SocketAddr>) -> Conn {
            if ON.load(Ordering::SeqCst) == 0 {
                return Conn(None);
            }
            Conn(Some(Record {
                conn: NEXT.fetch_add(1, Ordering::SeqCst),
                local,
                peer,
                entered_worker: false,
                frames: 0,
                expiry: None,
                terminal: None,
                before: [0; 5],
                after: [0; 5],
            }))
        }

        pub(crate) fn worker_entered(&mut self) {
            if let Some(r) = self.0.as_mut() {
                r.entered_worker = true;
            }
        }

        pub(crate) fn frame_done(&mut self, frames: u32) {
            if let Some(r) = self.0.as_mut() {
                r.frames = frames;
            }
        }

        /// Called immediately BEFORE the terminal classification runs.
        pub(crate) fn ending(
            &mut self,
            t: Terminal,
            deadlines: &InboundDeadlines,
            guard: Option<&ConnectionGuard>,
        ) {
            if let Some(r) = self.0.as_mut() {
                r.terminal = Some(t);
                r.expiry = match deadlines.expired() {
                    Some(Expiry::FirstFrame) => Some("first-frame"),
                    Some(Expiry::Idle) => Some("idle"),
                    Some(Expiry::Session) => Some("session"),
                    None => None,
                };
                r.before = counters(guard);
            }
        }

        /// Called immediately AFTER it.
        pub(crate) fn ended(&mut self, guard: Option<&ConnectionGuard>) {
            if let Some(r) = self.0.as_mut() {
                r.after = counters(guard);
            }
        }
    }

    impl Drop for Conn {
        fn drop(&mut self) {
            if let Some(r) = self.0.take() {
                log().lock().unwrap_or_else(|p| p.into_inner()).push(r);
            }
        }
    }
}

#[cfg(not(test))]
mod disabled {
    use super::Terminal;
    use crate::net_hardening::{ConnectionGuard, InboundDeadlines};
    use std::net::SocketAddr;

    pub(crate) struct Conn;

    impl Conn {
        #[inline]
        pub(crate) fn accepted(_local: Option<SocketAddr>, _peer: Option<SocketAddr>) -> Conn {
            Conn
        }
        #[inline]
        pub(crate) fn worker_entered(&mut self) {}
        #[inline]
        pub(crate) fn frame_done(&mut self, _frames: u32) {}
        #[inline]
        pub(crate) fn ending(
            &mut self,
            _t: Terminal,
            _d: &InboundDeadlines,
            _g: Option<&ConnectionGuard>,
        ) {
        }
        #[inline]
        pub(crate) fn ended(&mut self, _g: Option<&ConnectionGuard>) {}
    }
}
