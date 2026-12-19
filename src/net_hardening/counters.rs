//! Observability counters (Phase 119).
//!
//! Plain atomics, one set per hardened service, incremented on the decision path
//! itself — so a counter can never disagree with what the gate actually did.
//! They are **internal**: nothing here is exposed over a socket, and every value
//! is a count or a gauge, never a payload, an address book, or a secret.

use std::sync::atomic::{AtomicU64, Ordering};

/// Live counters for one service.
#[derive(Debug, Default)]
pub struct Counters {
    active_connections: AtomicU64,
    peak_connections: AtomicU64,
    accepted_connections: AtomicU64,
    closed_connections: AtomicU64,
    rejected_connections: AtomicU64,
    rejected_capacity: AtomicU64,
    rejected_per_ip: AtomicU64,
    rejected_throttled: AtomicU64,
    rejected_banned: AtomicU64,
    rejected_shutdown: AtomicU64,
    requests_admitted: AtomicU64,
    requests_rate_limited: AtomicU64,
    dropped_requests: AtomicU64,
    queue_rejections: AtomicU64,
    malformed_packets: AtomicU64,
    oversized_packets: AtomicU64,
    protocol_mismatches: AtomicU64,
    handshake_timeouts: AtomicU64,
    idle_timeouts: AtomicU64,
    peer_timeouts: AtomicU64,
    bans_issued: AtomicU64,
    active_workers: AtomicU64,
}

/// A consistent-enough read of every counter, for logging and assertions.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CounterSnapshot {
    /// Connections currently open.
    pub active_connections: u64,
    /// The highest simultaneous connection count seen.
    pub peak_connections: u64,
    /// Connections admitted since start.
    pub accepted_connections: u64,
    /// Connections that finished.
    pub closed_connections: u64,
    /// Connections refused, for any reason.
    pub rejected_connections: u64,
    /// Refused by the global connection cap.
    pub rejected_capacity: u64,
    /// Refused by the per-address cap.
    pub rejected_per_ip: u64,
    /// Refused by the accept throttle.
    pub rejected_throttled: u64,
    /// Refused because the peer is temporarily banned.
    pub rejected_banned: u64,
    /// Refused because the service is shutting down.
    pub rejected_shutdown: u64,
    /// Requests allowed through the rate limiter.
    pub requests_admitted: u64,
    /// Requests refused by the rate limiter.
    pub requests_rate_limited: u64,
    /// Requests dropped for any other reason.
    pub dropped_requests: u64,
    /// Items refused because a bounded queue was full.
    pub queue_rejections: u64,
    /// Malformed frames observed.
    pub malformed_packets: u64,
    /// Oversized frames observed.
    pub oversized_packets: u64,
    /// Protocol/version mismatches observed.
    pub protocol_mismatches: u64,
    /// Handshakes that ran past their deadline.
    pub handshake_timeouts: u64,
    /// Connections closed for being idle.
    pub idle_timeouts: u64,
    /// Read/write timeouts observed.
    pub peer_timeouts: u64,
    /// Temporary bans issued.
    pub bans_issued: u64,
    /// Worker threads currently running.
    pub active_workers: u64,
}

fn inc(c: &AtomicU64) -> u64 {
    c.fetch_add(1, Ordering::Relaxed) + 1
}
fn get(c: &AtomicU64) -> u64 {
    c.load(Ordering::Relaxed)
}

impl Counters {
    /// A zeroed set.
    pub fn new() -> Counters {
        Counters::default()
    }

    /// Connections currently open.
    pub fn active_connections(&self) -> u64 {
        get(&self.active_connections)
    }
    /// Worker threads currently running.
    pub fn active_workers(&self) -> u64 {
        get(&self.active_workers)
    }

    pub(crate) fn on_accept(&self) {
        inc(&self.accepted_connections);
        let now = inc(&self.active_connections);
        // Peak is advisory: a lost race only ever under-reports by one.
        if now > get(&self.peak_connections) {
            self.peak_connections.store(now, Ordering::Relaxed);
        }
    }

    pub(crate) fn on_close(&self) {
        inc(&self.closed_connections);
        // Saturating: a double release must never wrap the gauge to u64::MAX.
        let _ = self
            .active_connections
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
    }

    pub(crate) fn on_reject(&self, which: &AtomicU64) {
        inc(&self.rejected_connections);
        inc(which);
    }

    pub(crate) fn capacity_slot(&self) -> &AtomicU64 {
        &self.rejected_capacity
    }
    pub(crate) fn per_ip_slot(&self) -> &AtomicU64 {
        &self.rejected_per_ip
    }
    pub(crate) fn throttled_slot(&self) -> &AtomicU64 {
        &self.rejected_throttled
    }
    pub(crate) fn banned_slot(&self) -> &AtomicU64 {
        &self.rejected_banned
    }
    pub(crate) fn shutdown_slot(&self) -> &AtomicU64 {
        &self.rejected_shutdown
    }

    pub(crate) fn on_request_admitted(&self) {
        inc(&self.requests_admitted);
    }
    pub(crate) fn on_request_rate_limited(&self) {
        inc(&self.requests_rate_limited);
    }
    pub(crate) fn on_queue_rejection(&self) {
        inc(&self.queue_rejections);
    }
    pub(crate) fn on_ban(&self) {
        inc(&self.bans_issued);
    }

    /// Record a dropped request (the caller decided not to serve it).
    pub fn note_dropped_request(&self) {
        inc(&self.dropped_requests);
    }
    /// Record a malformed frame.
    pub fn note_malformed(&self) {
        inc(&self.malformed_packets);
    }
    /// Record an oversized frame.
    pub fn note_oversized(&self) {
        inc(&self.oversized_packets);
    }
    /// Record a protocol or version mismatch.
    pub fn note_protocol_mismatch(&self) {
        inc(&self.protocol_mismatches);
    }
    /// Record a handshake that ran past its deadline.
    pub fn note_handshake_timeout(&self) {
        inc(&self.handshake_timeouts);
    }
    /// Record a connection closed for idleness.
    pub fn note_idle_timeout(&self) {
        inc(&self.idle_timeouts);
    }
    /// Record a read/write timeout.
    pub fn note_peer_timeout(&self) {
        inc(&self.peer_timeouts);
    }
    /// Record a worker starting.
    pub fn worker_started(&self) {
        inc(&self.active_workers);
    }
    /// Record a worker exiting.
    pub fn worker_exited(&self) {
        let _ = self
            .active_workers
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
    }

    /// Read every counter.
    pub fn snapshot(&self) -> CounterSnapshot {
        CounterSnapshot {
            active_connections: get(&self.active_connections),
            peak_connections: get(&self.peak_connections),
            accepted_connections: get(&self.accepted_connections),
            closed_connections: get(&self.closed_connections),
            rejected_connections: get(&self.rejected_connections),
            rejected_capacity: get(&self.rejected_capacity),
            rejected_per_ip: get(&self.rejected_per_ip),
            rejected_throttled: get(&self.rejected_throttled),
            rejected_banned: get(&self.rejected_banned),
            rejected_shutdown: get(&self.rejected_shutdown),
            requests_admitted: get(&self.requests_admitted),
            requests_rate_limited: get(&self.requests_rate_limited),
            dropped_requests: get(&self.dropped_requests),
            queue_rejections: get(&self.queue_rejections),
            malformed_packets: get(&self.malformed_packets),
            oversized_packets: get(&self.oversized_packets),
            protocol_mismatches: get(&self.protocol_mismatches),
            handshake_timeouts: get(&self.handshake_timeouts),
            idle_timeouts: get(&self.idle_timeouts),
            peer_timeouts: get(&self.peer_timeouts),
            bans_issued: get(&self.bans_issued),
            active_workers: get(&self.active_workers),
        }
    }
}
