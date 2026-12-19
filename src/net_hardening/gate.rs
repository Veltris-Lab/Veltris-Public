//! The admission decision and its RAII guard (Phase 119).
//!
//! One function decides whether a connection may exist, in a fixed order chosen
//! so that **nothing is spent until every check has passed** (H-4):
//!
//! 1. **shutting down** — nothing new is admitted, ever;
//! 2. **banned** — a peer serving a temporary ban costs one map lookup;
//! 3. **per-address cap** — one peer cannot occupy the whole service;
//! 4. **global cap** — the service's total exposure;
//! 5. **per-source accept throttle** — one source group (an IPv4 address, or an
//!    IPv6 /64) gets its own share of accepts;
//! 6. **global accept throttle** — a connection flood from many sources is still
//!    refused before it can consume a slot.
//!
//! Only an admitted connection spends tokens, one from its source's bucket and
//! one from the global bucket, together under the gate's lock. A refused attempt
//! — banned, capped, or throttled — spends none, so a source that has used up
//! its share cannot drain the allowance every other source depends on.
//!
//! Success returns a [`ConnectionGuard`]. The guard is the accounting: it holds
//! the global and per-address slots and releases both on drop, so a connection
//! handler that returns early, errors, or panics can never leak a slot. There is
//! no manual "decrement" call anywhere for a caller to forget.

use std::net::IpAddr;
use std::sync::Arc;

use super::reputation::Offence;
use super::{Hardening, ServiceKind};

/// Why a connection or request was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AdmitError {
    /// The service is shutting down.
    ShuttingDown,
    /// The global connection cap is reached.
    GlobalCap {
        /// Connections currently open.
        active: usize,
        /// The cap.
        max: usize,
    },
    /// This address already holds its share of connections.
    PerIpCap {
        /// Connections this address holds.
        active: usize,
        /// The cap.
        max: usize,
    },
    /// Connections are arriving faster than the accept throttle allows.
    Throttled {
        /// Milliseconds until another accept is allowed.
        retry_after_ms: u64,
    },
    /// The peer is serving a temporary ban.
    Banned {
        /// Milliseconds until the ban expires.
        retry_after_ms: u64,
    },
    /// The address is over its request rate limit.
    RateLimited {
        /// Milliseconds until another request is allowed.
        retry_after_ms: u64,
    },
    /// A bounded queue is full.
    QueueFull {
        /// The current depth.
        depth: usize,
        /// The bound.
        max: usize,
    },
}

impl AdmitError {
    /// A stable label for logs and counters. Fixed strings only — a reason can
    /// never carry a path, a credential, or peer-supplied text.
    pub fn reason(self) -> &'static str {
        match self {
            AdmitError::ShuttingDown => "shutting_down",
            AdmitError::GlobalCap { .. } => "global_cap",
            AdmitError::PerIpCap { .. } => "per_ip_cap",
            AdmitError::Throttled { .. } => "accept_throttled",
            AdmitError::Banned { .. } => "banned",
            AdmitError::RateLimited { .. } => "rate_limited",
            AdmitError::QueueFull { .. } => "queue_full",
        }
    }

    /// Milliseconds a client should wait, when waiting would help.
    pub fn retry_after_ms(self) -> Option<u64> {
        match self {
            AdmitError::Throttled { retry_after_ms }
            | AdmitError::Banned { retry_after_ms }
            | AdmitError::RateLimited { retry_after_ms } => Some(retry_after_ms),
            _ => None,
        }
    }
}

impl core::fmt::Display for AdmitError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AdmitError {}

/// Proof that a connection was admitted, and the thing that releases it.
///
/// Holding one means the global slot and the per-address slot are yours. Drop
/// releases both exactly once, whatever path the handler exits by.
#[derive(Debug)]
pub struct ConnectionGuard {
    hardening: Arc<Hardening>,
    ip: IpAddr,
    released: bool,
}

impl ConnectionGuard {
    pub(crate) fn new(hardening: Arc<Hardening>, ip: IpAddr) -> ConnectionGuard {
        ConnectionGuard {
            hardening,
            ip,
            released: false,
        }
    }

    /// The peer this connection belongs to.
    pub fn ip(&self) -> IpAddr {
        self.ip
    }

    /// The service this connection belongs to.
    pub fn service(&self) -> ServiceKind {
        self.hardening.service()
    }

    /// The hardening context, for counters and further checks.
    pub fn hardening(&self) -> &Arc<Hardening> {
        &self.hardening
    }

    /// Record misbehaviour against this peer. Returns `true` if it just earned a
    /// temporary ban.
    pub fn note(&self, offence: Offence) -> bool {
        self.hardening.note_offence(self.ip, offence)
    }

    /// Release early rather than at end of scope.
    pub fn release(mut self) {
        self.release_now();
    }

    fn release_now(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.hardening.release_connection(self.ip);
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.release_now();
    }
}
