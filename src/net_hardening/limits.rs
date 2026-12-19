//! Every bound a hardened listener enforces (Phase 119).
//!
//! One flat, explicit structure: an operator can read the whole exposure of a
//! service from a single value, and a reviewer can see that nothing is left
//! unbounded. Defaults are deliberately conservative; [`HardeningLimits::testing`]
//! shrinks them so the bounds can actually be reached in a test.

use std::time::Duration;

/// The bounds one hardened service enforces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HardeningLimits {
    // -- connections ------------------------------------------------------
    /// Maximum simultaneous inbound connections across all peers.
    pub max_connections: usize,
    /// Maximum simultaneous inbound connections from one remote address.
    pub max_connections_per_ip: usize,
    /// Accepts allowed in one burst before throttling applies.
    pub accept_burst: u64,
    /// Sustained accepts per second once the burst is spent.
    pub accepts_per_sec: u64,
    /// Accepts one source group may make in a burst. A source group is an IPv4
    /// address, or an IPv6 /64 (H-4).
    pub per_source_accept_burst: u64,
    /// Sustained accepts per second for one source group, so no single source
    /// can take the whole global accept allowance (H-4).
    pub per_source_accepts_per_sec: u64,

    // -- requests ---------------------------------------------------------
    /// Requests one address may make in a burst.
    pub request_burst: u64,
    /// Sustained requests per second per address.
    pub requests_per_sec: u64,

    // -- timeouts ---------------------------------------------------------
    /// How long a connection may take to complete its handshake.
    pub handshake_timeout: Duration,
    /// How long a connection may be silent.
    pub idle_timeout: Duration,
    /// The longest an inbound connection may last, however active it is (M-3).
    /// Not an operator setting: every client this node runs ends its sessions
    /// within 30 s, so this only ever closes a connection held on purpose.
    pub max_session: Duration,
    /// Socket read timeout.
    pub read_timeout: Duration,
    /// Socket write timeout.
    pub write_timeout: Duration,

    // -- memory -----------------------------------------------------------
    /// Largest single message accepted, checked before allocation.
    pub max_message_bytes: usize,
    /// Deepest queue any per-connection buffer may reach.
    pub max_queue_depth: usize,
    /// Most work items that may be pending at once.
    pub max_pending_jobs: usize,
    /// Most worker threads a service may hold.
    pub max_workers: usize,
    /// Most peers the reputation table tracks.
    pub max_tracked_peers: usize,

    // -- reputation -------------------------------------------------------
    /// Score at which a peer is temporarily banned.
    pub ban_threshold: u32,
    /// How long a temporary ban lasts.
    pub ban_duration: Duration,
    /// How fast a peer's score decays, in points per second.
    pub score_decay_per_sec: u32,

    // -- shutdown ---------------------------------------------------------
    /// How long shutdown waits for connections to drain before reporting.
    pub drain_deadline: Duration,
}

impl Default for HardeningLimits {
    fn default() -> HardeningLimits {
        HardeningLimits {
            max_connections: 128,
            max_connections_per_ip: 8,
            accept_burst: 64,
            accepts_per_sec: 32,
            per_source_accept_burst: 16,
            per_source_accepts_per_sec: 8,
            request_burst: 240,
            requests_per_sec: 60,
            handshake_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(300),
            max_session: Duration::from_secs(120),
            read_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(30),
            max_message_bytes: 4 * 1024 * 1024,
            max_queue_depth: 64,
            max_pending_jobs: 4096,
            max_workers: 32,
            max_tracked_peers: 1024,
            ban_threshold: 100,
            ban_duration: Duration::from_secs(600),
            score_decay_per_sec: 1,
            drain_deadline: Duration::from_secs(10),
        }
    }
}

impl HardeningLimits {
    /// Small bounds and short timeouts, so a test can actually reach them.
    pub fn testing() -> HardeningLimits {
        HardeningLimits {
            max_connections: 8,
            max_connections_per_ip: 2,
            accept_burst: 8,
            accepts_per_sec: 4,
            // As large as the global throttle, so single-address tests behave as
            // before; the per-source limit has its own tests.
            per_source_accept_burst: 8,
            per_source_accepts_per_sec: 4,
            request_burst: 4,
            requests_per_sec: 2,
            handshake_timeout: Duration::from_secs(2),
            idle_timeout: Duration::from_secs(5),
            max_session: Duration::from_secs(10),
            read_timeout: Duration::from_secs(2),
            write_timeout: Duration::from_secs(2),
            max_message_bytes: 64 * 1024,
            max_queue_depth: 4,
            max_pending_jobs: 16,
            max_workers: 4,
            max_tracked_peers: 8,
            ban_threshold: 20,
            ban_duration: Duration::from_secs(30),
            score_decay_per_sec: 1,
            drain_deadline: Duration::from_secs(5),
        }
    }

    /// Reject a nonsensical configuration with an operator-facing reason.
    ///
    /// A misconfigured bound is worse than none, because it reads as protection
    /// while providing none — so this is checked once, at construction.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.max_connections == 0 {
            return Err("max_connections must be at least 1");
        }
        if self.max_connections_per_ip == 0 {
            return Err("max_connections_per_ip must be at least 1");
        }
        if self.max_connections_per_ip > self.max_connections {
            return Err("max_connections_per_ip cannot exceed max_connections");
        }
        if self.accept_burst == 0 || self.accepts_per_sec == 0 {
            return Err("accept throttle must allow at least one accept per second");
        }
        if self.per_source_accept_burst == 0 || self.per_source_accepts_per_sec == 0 {
            return Err("per-source accept throttle must allow at least one accept per second");
        }
        if self.request_burst == 0 || self.requests_per_sec == 0 {
            return Err("request rate limit must allow at least one request per second");
        }
        if self.max_message_bytes == 0 {
            return Err("max_message_bytes must be at least 1");
        }
        if self.max_queue_depth == 0 {
            return Err("max_queue_depth must be at least 1");
        }
        if self.max_pending_jobs == 0 {
            return Err("max_pending_jobs must be at least 1");
        }
        if self.max_workers == 0 {
            return Err("max_workers must be at least 1");
        }
        if self.max_tracked_peers == 0 {
            return Err("max_tracked_peers must be at least 1");
        }
        if self.ban_threshold == 0 {
            return Err("ban_threshold must be at least 1");
        }
        if self.ban_duration.is_zero() {
            return Err("ban_duration must be non-zero");
        }
        Ok(())
    }

    /// The ban duration in milliseconds (the unit the gate works in).
    pub fn ban_duration_ms(&self) -> u64 {
        self.ban_duration.as_millis().min(u64::MAX as u128) as u64
    }
}
