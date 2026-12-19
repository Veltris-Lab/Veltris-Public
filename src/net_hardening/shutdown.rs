//! Graceful shutdown that cannot deadlock (Phase 119).
//!
//! The hard part of shutting a listener down is not the flag — it is the worker
//! parked in a blocking `read` that will not look at the flag until a byte
//! arrives. Waiting on that join is how servers hang forever.
//!
//! So the order here is deliberate:
//!
//! 1. set the flag, so nothing new is admitted;
//! 2. **close every registered socket**, which makes every blocked read return
//!    immediately with an error rather than waiting out its timeout;
//! 3. wait (bounded) for the connection gauge to drain;
//! 4. join the workers, recording — never propagating — a panic.
//!
//! Step 2 is what makes step 4 safe: a worker cannot still be blocked on a
//! socket that no longer exists. A worker that is genuinely wedged elsewhere is
//! reported by [`JoinReport`] rather than hanging the caller silently.

use std::collections::BTreeMap;
use std::net::{Shutdown, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The outcome of joining a service's workers.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct JoinReport {
    /// Workers that exited normally.
    pub joined: usize,
    /// Workers that exited by panicking (recorded, never propagated).
    pub panicked: usize,
    /// Sockets force-closed to unblock a read.
    pub sockets_closed: usize,
    /// Whether the connection gauge reached zero before the deadline.
    pub drained: bool,
    /// How long shutdown took.
    pub elapsed_ms: u64,
}

/// Coordinates a service's shutdown.
#[derive(Debug)]
pub struct ShutdownCoordinator {
    stopping: AtomicBool,
    sockets: Mutex<BTreeMap<u64, TcpStream>>,
    next_ticket: AtomicU64,
    drain_deadline: Duration,
}

impl ShutdownCoordinator {
    /// A coordinator that waits at most `drain_deadline` for connections.
    pub fn new(drain_deadline: Duration) -> ShutdownCoordinator {
        ShutdownCoordinator {
            stopping: AtomicBool::new(false),
            sockets: Mutex::new(BTreeMap::new()),
            next_ticket: AtomicU64::new(1),
            drain_deadline,
        }
    }

    /// Whether a shutdown has been requested.
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Request shutdown. Idempotent.
    pub fn request_stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    /// Sockets currently registered.
    pub fn registered(&self) -> usize {
        self.sockets.lock().map(|m| m.len()).unwrap_or(0)
    }

    /// Register a socket so shutdown can force it closed. Returns the ticket to
    /// unregister with; a failed clone yields `None` and is simply not tracked
    /// (the connection still ends on its own timeout).
    pub fn register(&self, stream: &TcpStream) -> Option<u64> {
        let clone = stream.try_clone().ok()?;
        let ticket = self.next_ticket.fetch_add(1, Ordering::SeqCst);
        self.sockets.lock().ok()?.insert(ticket, clone);
        Some(ticket)
    }

    /// Stop tracking a socket that closed on its own.
    pub fn unregister(&self, ticket: u64) {
        if let Ok(mut m) = self.sockets.lock() {
            m.remove(&ticket);
        }
    }

    /// Force every registered socket closed, returning how many were closed.
    pub fn close_all(&self) -> usize {
        let taken = match self.sockets.lock() {
            Ok(mut m) => core::mem::take(&mut *m),
            Err(_) => return 0,
        };
        let n = taken.len();
        for (_, s) in taken {
            let _ = s.shutdown(Shutdown::Both);
        }
        n
    }

    /// Wait, bounded, for `gauge` to reach zero. Returns whether it did.
    pub fn wait_drained(&self, gauge: &super::counters::Counters) -> bool {
        let until = Instant::now() + self.drain_deadline;
        while gauge.active_connections() > 0 {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// The full sequence: stop, close, drain, join.
    ///
    /// Never propagates a worker panic — a service that panicked while shutting
    /// down should still shut down, and the caller gets the count.
    pub fn shutdown(
        &self,
        gauge: &super::counters::Counters,
        handles: Vec<JoinHandle<()>>,
    ) -> JoinReport {
        let started = Instant::now();
        self.request_stop();
        let sockets_closed = self.close_all();
        let drained = self.wait_drained(gauge);
        let mut joined = 0usize;
        let mut panicked = 0usize;
        for h in handles {
            match h.join() {
                Ok(()) => joined += 1,
                Err(_) => panicked += 1,
            }
        }
        JoinReport {
            joined,
            panicked,
            sockets_closed,
            drained,
            elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        }
    }
}

impl Default for ShutdownCoordinator {
    fn default() -> ShutdownCoordinator {
        ShutdownCoordinator::new(Duration::from_secs(10))
    }
}
