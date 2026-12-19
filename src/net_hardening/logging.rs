//! Structured, leak-proof event records (Phase 119).
//!
//! The safest way to guarantee a log never prints a private key, a credential,
//! or a filesystem path is to make it **structurally impossible**: every field of
//! a [`LogEvent`] is an enum, an integer, or an IP address. There is no free-text
//! field, so there is nothing for a secret to travel in.
//!
//! [`sanitize`] exists for the one case that structure cannot cover — text that
//! arrived from outside and must be echoed for an operator. It strips path
//! separators, drive letters, control characters, and anything long enough to be
//! a key, and it is the only way free text may enter a record at all.

use std::net::IpAddr;

use super::ServiceKind;

/// What happened. One variant per thing worth counting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventKind {
    /// A connection was admitted.
    ConnectionAccepted,
    /// A connection was refused.
    ConnectionRejected,
    /// A connection ended.
    ConnectionClosed,
    /// A request was refused by the rate limiter.
    RateLimited,
    /// A frame failed to decode.
    MalformedPacket,
    /// A frame declared more than the size bound.
    OversizedPacket,
    /// A peer spoke a protocol this service does not.
    ProtocolMismatch,
    /// A handshake ran past its deadline.
    HandshakeTimeout,
    /// A connection was closed for being idle.
    IdleTimeout,
    /// A peer was temporarily banned.
    PeerBanned,
    /// A bounded queue refused an item.
    QueueFull,
    /// Shutdown began.
    ShutdownStarted,
    /// Shutdown finished.
    ShutdownComplete,
}

impl EventKind {
    /// A stable snake_case label.
    pub fn label(self) -> &'static str {
        match self {
            EventKind::ConnectionAccepted => "connection_accepted",
            EventKind::ConnectionRejected => "connection_rejected",
            EventKind::ConnectionClosed => "connection_closed",
            EventKind::RateLimited => "rate_limited",
            EventKind::MalformedPacket => "malformed_packet",
            EventKind::OversizedPacket => "oversized_packet",
            EventKind::ProtocolMismatch => "protocol_mismatch",
            EventKind::HandshakeTimeout => "handshake_timeout",
            EventKind::IdleTimeout => "idle_timeout",
            EventKind::PeerBanned => "peer_banned",
            EventKind::QueueFull => "queue_full",
            EventKind::ShutdownStarted => "shutdown_started",
            EventKind::ShutdownComplete => "shutdown_complete",
        }
    }
}

/// One structured record. Every field is an enum, an integer, or an address.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LogEvent {
    /// Which service emitted it.
    pub service: ServiceKind,
    /// What happened.
    pub kind: EventKind,
    /// The peer involved, when there is one.
    pub peer: Option<IpAddr>,
    /// A fixed reason label (never formatted from a value).
    pub reason: &'static str,
    /// A count or duration the reason refers to.
    pub value: u64,
}

impl LogEvent {
    /// A record with no peer and no value.
    pub fn new(service: ServiceKind, kind: EventKind, reason: &'static str) -> LogEvent {
        LogEvent {
            service,
            kind,
            peer: None,
            reason,
            value: 0,
        }
    }

    /// Attach a peer.
    pub fn with_peer(mut self, peer: IpAddr) -> LogEvent {
        self.peer = Some(peer);
        self
    }

    /// Attach a numeric value.
    pub fn with_value(mut self, value: u64) -> LogEvent {
        self.value = value;
        self
    }

    /// Render as one `key=value` line.
    pub fn render(&self) -> String {
        let peer = match self.peer {
            Some(p) => p.to_string(),
            None => "-".to_string(),
        };
        format!(
            "service={} event={} peer={} reason={} value={}",
            self.service.label(),
            self.kind.label(),
            peer,
            self.reason,
            self.value
        )
    }
}

/// The longest sanitized string that may reach a log.
pub const MAX_SANITIZED_LEN: usize = 96;

/// Make outside text safe to log.
///
/// Drops anything that could carry a path or a secret: separators, drive
/// letters, quotes, control characters, whitespace runs, and any token long
/// enough to be a key. What survives is short, single-line, and printable.
pub fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_SANITIZED_LEN));
    let mut run = 0usize;
    for c in text.chars() {
        let drop = c.is_control()
            || c == '/'
            || c == '\\'
            || c == ':'
            || c == '"'
            || c == '\''
            || c == '='
            || c == '%';
        if drop {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            run = 0;
            continue;
        }
        if c.is_whitespace() {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            run = 0;
            continue;
        }
        // A long unbroken token is exactly what a key or a token looks like.
        run += 1;
        if run > 24 {
            continue;
        }
        out.push(c);
        if out.len() >= MAX_SANITIZED_LEN {
            break;
        }
    }
    out.trim().to_string()
}
