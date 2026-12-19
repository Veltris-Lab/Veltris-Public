//! Peer scoring with **temporary** bans (Phase 119).
//!
//! Deliberately simple, and deliberately forgetful:
//!
//! - a peer accumulates points for observable misbehaviour;
//! - points decay with time, so a peer that stops misbehaving recovers on its
//!   own — no operator action, no allowlist;
//! - crossing the threshold buys a **temporary** ban and nothing more;
//! - **nothing is persisted.** There is no peer database, so a restart forgives
//!   everyone. That is the intended property: a scoring bug can cost at most one
//!   ban duration, never a permanent partition of the network.
//!
//! The table is bounded and its eviction is deterministic, so a flood of unique
//! addresses cannot grow it and cannot evict a currently-banned peer while an
//! unbanned one is available.

use std::collections::BTreeMap;
use std::net::IpAddr;

/// Something a peer did that counts against it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Offence {
    /// A frame that could not be decoded.
    MalformedPacket,
    /// A frame declaring more than the size bound.
    OversizedPacket,
    /// A version or protocol the service does not speak.
    ProtocolMismatch,
    /// A message arriving out of the order the protocol defines.
    InvalidOrdering,
    /// A second handshake on an established session.
    DuplicateHandshake,
    /// A read or write that ran out of time.
    Timeout,
    /// Requests beyond the rate limit.
    RateAbuse,
    /// Repeated connect/disconnect churn.
    AbruptDisconnect,
    /// Unsolicited or repeated traffic.
    Spam,
}

impl Offence {
    /// Points this offence costs.
    ///
    /// Structural violations (a frame that cannot be parsed, a protocol the peer
    /// does not speak) cost more than operational ones (a timeout), because a
    /// timeout is often the network's fault and a malformed frame never is.
    pub fn penalty(self) -> u32 {
        match self {
            Offence::MalformedPacket => 20,
            Offence::OversizedPacket => 25,
            Offence::ProtocolMismatch => 20,
            Offence::InvalidOrdering => 15,
            Offence::DuplicateHandshake => 15,
            Offence::Timeout => 5,
            Offence::RateAbuse => 10,
            Offence::AbruptDisconnect => 3,
            Offence::Spam => 10,
        }
    }

    /// A stable label for structured logs.
    pub fn label(self) -> &'static str {
        match self {
            Offence::MalformedPacket => "malformed_packet",
            Offence::OversizedPacket => "oversized_packet",
            Offence::ProtocolMismatch => "protocol_mismatch",
            Offence::InvalidOrdering => "invalid_ordering",
            Offence::DuplicateHandshake => "duplicate_handshake",
            Offence::Timeout => "timeout",
            Offence::RateAbuse => "rate_abuse",
            Offence::AbruptDisconnect => "abrupt_disconnect",
            Offence::Spam => "spam",
        }
    }
}

/// What is remembered about one peer, for as long as it is remembered.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PeerRecord {
    /// Current score, before decay is applied.
    pub score: u32,
    /// When the score was last brought up to date.
    pub scored_at_ms: u64,
    /// Offences recorded.
    pub offences: u64,
    /// When the current ban ends (`0` if not banned).
    pub banned_until_ms: u64,
    /// Bans this peer has collected while it has been tracked.
    pub bans: u64,
    /// When the peer was last seen.
    pub last_seen_ms: u64,
}

/// A bounded, decaying peer-score table.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reputation {
    peers: BTreeMap<IpAddr, PeerRecord>,
    max_tracked: usize,
    ban_threshold: u32,
    ban_duration_ms: u64,
    decay_per_sec: u32,
}

impl Reputation {
    /// An empty table.
    pub fn new(
        max_tracked: usize,
        ban_threshold: u32,
        ban_duration_ms: u64,
        decay_per_sec: u32,
    ) -> Reputation {
        Reputation {
            peers: BTreeMap::new(),
            max_tracked: max_tracked.max(1),
            ban_threshold: ban_threshold.max(1),
            ban_duration_ms: ban_duration_ms.max(1),
            decay_per_sec,
        }
    }

    /// Peers currently tracked.
    pub fn len(&self) -> usize {
        self.peers.len()
    }
    /// Whether no peer is tracked.
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }
    /// Every record, ordered by address.
    pub fn iter(&self) -> impl Iterator<Item = (&IpAddr, &PeerRecord)> {
        self.peers.iter()
    }
    /// The raw record for `ip`, if tracked.
    pub fn record(&self, ip: &IpAddr) -> Option<&PeerRecord> {
        self.peers.get(ip)
    }

    /// The score `ip` has at `now_ms`, after decay.
    pub fn score(&self, ip: &IpAddr, now_ms: u64) -> u32 {
        match self.peers.get(ip) {
            None => 0,
            Some(r) => decayed(r, now_ms, self.decay_per_sec),
        }
    }

    /// Milliseconds of ban remaining for `ip`, or `None` if it may connect.
    pub fn banned_for(&self, ip: &IpAddr, now_ms: u64) -> Option<u64> {
        let r = self.peers.get(ip)?;
        if r.banned_until_ms > now_ms {
            Some(r.banned_until_ms - now_ms)
        } else {
            None
        }
    }

    /// Record an offence. Returns `true` if this call is what banned the peer.
    pub fn note(&mut self, ip: IpAddr, offence: Offence, now_ms: u64) -> bool {
        self.make_room(&ip, now_ms);
        let decay = self.decay_per_sec;
        let threshold = self.ban_threshold;
        let duration = self.ban_duration_ms;
        let entry = self.peers.entry(ip).or_insert(PeerRecord {
            scored_at_ms: now_ms,
            last_seen_ms: now_ms,
            ..PeerRecord::default()
        });
        let current = decayed(entry, now_ms, decay);
        entry.score = current.saturating_add(offence.penalty());
        entry.scored_at_ms = now_ms;
        entry.last_seen_ms = now_ms;
        entry.offences = entry.offences.saturating_add(1);
        let already_banned = entry.banned_until_ms > now_ms;
        if entry.score >= threshold && !already_banned {
            entry.banned_until_ms = now_ms.saturating_add(duration);
            entry.bans = entry.bans.saturating_add(1);
            // The score is spent on the ban, so serving the ban really clears
            // the slate instead of leaving the peer one point from the next one.
            entry.score = 0;
            return true;
        }
        false
    }

    /// Note that a peer connected without misbehaving.
    pub fn note_seen(&mut self, ip: IpAddr, now_ms: u64) {
        if let Some(r) = self.peers.get_mut(&ip) {
            r.last_seen_ms = now_ms;
        }
    }

    /// Drop records that are neither banned nor carrying any score.
    pub fn prune(&mut self, now_ms: u64) -> usize {
        let decay = self.decay_per_sec;
        let before = self.peers.len();
        self.peers
            .retain(|_, r| r.banned_until_ms > now_ms || decayed(r, now_ms, decay) > 0);
        before - self.peers.len()
    }

    /// Forget everything. Bans are temporary by design; this is what a restart
    /// does implicitly, exposed so an operator can do it explicitly.
    pub fn clear(&mut self) {
        self.peers.clear();
    }

    /// Make room for `ip` if the table is full.
    ///
    /// Deterministic: prune what has expired first, then evict the *unbanned*
    /// peer with the lowest live score (ties by address), so a flood of fresh
    /// addresses can never displace a peer that is currently serving a ban.
    fn make_room(&mut self, ip: &IpAddr, now_ms: u64) {
        if self.peers.contains_key(ip) || self.peers.len() < self.max_tracked {
            return;
        }
        self.prune(now_ms);
        let decay = self.decay_per_sec;
        while self.peers.len() >= self.max_tracked {
            let victim = self
                .peers
                .iter()
                .filter(|(_, r)| r.banned_until_ms <= now_ms)
                .min_by_key(|(k, r)| (decayed(r, now_ms, decay), **k))
                .map(|(k, _)| *k)
                // Every tracked peer is banned: give up the oldest ban rather
                // than refusing to track anything new.
                .or_else(|| {
                    self.peers
                        .iter()
                        .min_by_key(|(k, r)| (r.banned_until_ms, **k))
                        .map(|(k, _)| *k)
                });
            match victim {
                Some(v) => {
                    self.peers.remove(&v);
                }
                None => break,
            }
        }
    }
}

/// A record's score once decay up to `now_ms` is applied.
fn decayed(r: &PeerRecord, now_ms: u64, decay_per_sec: u32) -> u32 {
    if decay_per_sec == 0 {
        return r.score;
    }
    let elapsed_secs = now_ms.saturating_sub(r.scored_at_ms) / 1000;
    let loss = elapsed_secs.saturating_mul(decay_per_sec as u64);
    r.score.saturating_sub(loss.min(u32::MAX as u64) as u32)
}
