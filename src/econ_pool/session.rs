//! Sessions, worker authentication, and per-session limits (Phase 118).
//!
//! # Trust boundary
//!
//! A session is the only thing a remote miner controls, and it can reach exactly
//! four verbs: greet, authorize, subscribe, submit. It never holds a key, never
//! sees the wallet (which is not linked into this layer at all), never names a
//! parent, a Merkle root, or a target, and never reaches the node's JSON-RPC
//! surface. Everything else it can do is bounded arithmetic on its own counters.
//!
//! # Authentication
//!
//! Two equivalent sources of truth, both compared in constant time:
//!
//! - **configured credentials** — an explicit per-worker secret; or
//! - **derived tokens** — `BLAKE3-keyed(pool_key, "Veltris/pool-worker-token/1" ‖
//!   worker)`, so an operator can hand out per-worker tokens without storing a
//!   table. This is a keyed MAC from the same BLAKE3 the rest of the node uses,
//!   not a hand-rolled construction, and no password encryption is invented.
//!
//! Authorization is required **before** a job is delivered or a share accepted,
//! and repeated failures from one address are throttled.
//!
//! # Transport security
//!
//! There is no TLS in this phase. Credentials therefore cross the wire in the
//! clear, so the protocol is suitable **only** for a trusted or private network,
//! or behind a secure tunnel. This is stated again in the phase document.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::u256::U256;

use super::errors::{NameError, PoolError};
use super::jobs::NoncePartition;
use super::protocol::{Credential, Message, ct_eq_bytes};

/// Domain tag for derived worker tokens.
pub const TOKEN_TAG: &[u8] = b"Veltris/pool-worker-token/1";

/// The token for `worker` under `key`: a keyed BLAKE3 MAC over the tag and the
/// canonical worker name. Deterministic, so an operator can regenerate it.
pub fn worker_token(key: &[u8; 32], worker: &str) -> [u8; 32] {
    let mut data = Vec::with_capacity(TOKEN_TAG.len() + worker.len());
    data.extend_from_slice(TOKEN_TAG);
    data.extend_from_slice(worker.as_bytes());
    *blake3::keyed_hash(key, &data).as_bytes()
}

/// Canonicalize a worker name: trim ASCII whitespace, lowercase, then accept only
/// `[a-z0-9._-]` within the length bound. Deterministic, so the same miner always
/// accrues to the same accounting record.
pub fn canonical_worker_name(raw: &str, max_len: usize) -> Result<String, NameError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(NameError::Empty);
    }
    if trimmed.len() > max_len {
        return Err(NameError::TooLong {
            got: trimmed.len(),
            max: max_len,
        });
    }
    let lowered: String = trimmed.to_ascii_lowercase();
    for c in lowered.chars() {
        let ok = c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-';
        if !ok {
            return Err(NameError::BadCharacter);
        }
    }
    Ok(lowered)
}

// ---------------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------------

/// How workers authenticate.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct PoolAuth {
    /// Explicit per-worker credentials (canonical worker name → secret).
    credentials: BTreeMap<String, Credential>,
    /// A pool key from which per-worker tokens are derived.
    token_key: Option<[u8; 32]>,
}

impl PoolAuth {
    /// An authenticator with no accepted worker. Every attempt fails.
    pub fn none() -> PoolAuth {
        PoolAuth::default()
    }

    /// Authenticate against derived tokens.
    pub fn with_token_key(key: [u8; 32]) -> PoolAuth {
        PoolAuth {
            credentials: BTreeMap::new(),
            token_key: Some(key),
        }
    }

    /// Add an explicit credential for `worker` (already canonical).
    pub fn with_credential(mut self, worker: &str, secret: &[u8]) -> PoolAuth {
        if let Ok(c) = Credential::new(secret) {
            self.credentials.insert(worker.to_string(), c);
        }
        self
    }

    /// The token this authenticator expects for `worker`, if it derives tokens.
    pub fn expected_token(&self, worker: &str) -> Option<[u8; 32]> {
        self.token_key.as_ref().map(|k| worker_token(k, worker))
    }

    /// Whether an explicit credential is configured for `worker`.
    pub fn has_credential(&self, worker: &str) -> bool {
        self.credentials.contains_key(worker)
    }

    /// Whether `presented` authenticates `worker`. Constant-time throughout; the
    /// answer never distinguishes "unknown worker" from "wrong secret".
    pub fn verify(&self, worker: &str, presented: &Credential) -> bool {
        if let Some(expected) = self.credentials.get(worker) {
            return expected.ct_eq(presented);
        }
        if let Some(expected) = self.expected_token(worker) {
            return ct_eq_bytes(&expected, presented.expose());
        }
        false
    }
}

/// Failed-attempt bookkeeping for one address.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct AuthFailures {
    count: u32,
    blocked_until: u64,
    last_seen: u64,
}

/// Throttling of repeated authentication failures, per address.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AuthThrottle {
    entries: BTreeMap<String, AuthFailures>,
    max_entries: usize,
}

impl AuthThrottle {
    /// A throttle tracking at most `max_entries` addresses.
    pub fn new(max_entries: usize) -> AuthThrottle {
        AuthThrottle {
            entries: BTreeMap::new(),
            max_entries: max_entries.max(1),
        }
    }

    /// Tracked addresses.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Whether nothing is tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Consecutive failures recorded for `addr`.
    pub fn failures(&self, addr: &str) -> u32 {
        self.entries.get(addr).map(|e| e.count).unwrap_or(0)
    }

    /// Whether `addr` is currently blocked, and for how much longer.
    pub fn blocked_for(&self, addr: &str, now: u64) -> Option<u64> {
        let e = self.entries.get(addr)?;
        if e.blocked_until > now {
            Some(e.blocked_until - now)
        } else {
            None
        }
    }

    /// Record a failure; blocks the address once `max_failures` is reached.
    pub fn record_failure(&mut self, addr: &str, now: u64, max_failures: u32, backoff: u64) {
        self.evict_if_needed(now);
        let e = self.entries.entry(addr.to_string()).or_default();
        e.count = e.count.saturating_add(1);
        e.last_seen = now;
        if e.count >= max_failures {
            e.blocked_until = now.saturating_add(backoff);
        }
    }

    /// Clear the record for `addr` after a success.
    pub fn record_success(&mut self, addr: &str) {
        self.entries.remove(addr);
    }

    fn evict_if_needed(&mut self, now: u64) {
        while self.entries.len() >= self.max_entries {
            // Drop the least recently seen entry that is not currently blocking.
            let victim = self
                .entries
                .iter()
                .filter(|(_, e)| e.blocked_until <= now)
                .min_by_key(|(k, e)| (e.last_seen, (*k).clone()))
                .map(|(k, _)| k.clone())
                .or_else(|| self.entries.keys().next().cloned());
            match victim {
                Some(k) => {
                    self.entries.remove(&k);
                }
                None => break,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

/// How far a session has progressed through the handshake.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum SessionState {
    /// Connected; nothing negotiated.
    Connected,
    /// `Hello` accepted.
    Greeted,
    /// A worker is authorized.
    Authorized,
    /// A search partition is assigned.
    Subscribed,
}

/// One miner connection's server-side state.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Session {
    /// The session identity.
    pub id: u64,
    /// The peer address, as text (used only for per-address limits).
    pub addr: String,
    /// The client-supplied agent string (bounded, never interpreted).
    pub agent: String,
    /// The authorized worker, once authorized.
    pub worker: Option<String>,
    /// Handshake progress.
    pub state: SessionState,
    /// The assigned search partition, once subscribed.
    pub partition: Option<NoncePartition>,
    /// The share target in force for this session's jobs.
    pub share_target: U256,
    /// When the session opened (unix seconds).
    pub created_at: u64,
    /// When it last sent anything (unix seconds).
    pub last_activity: u64,
    /// Requests counted in the current rate window.
    pub requests_in_window: u32,
    /// When the current rate window began.
    pub window_start: u64,
    /// Server-initiated messages waiting to be flushed.
    pub outbound: VecDeque<Message>,
    /// Shares this session submitted.
    pub submissions: u64,
    /// Shares this session had credited.
    pub accepted: u64,
}

impl Session {
    /// A new session from `addr` at `now`.
    pub fn new(id: u64, addr: &str, now: u64, share_target: U256) -> Session {
        Session {
            id,
            addr: addr.to_string(),
            agent: String::new(),
            worker: None,
            state: SessionState::Connected,
            partition: None,
            share_target,
            created_at: now,
            last_activity: now,
            requests_in_window: 0,
            window_start: now,
            outbound: VecDeque::new(),
            submissions: 0,
            accepted: 0,
        }
    }

    /// Whether the session has authorized a worker.
    pub fn is_authorized(&self) -> bool {
        self.state >= SessionState::Authorized
    }
    /// Whether the session holds a partition.
    pub fn is_subscribed(&self) -> bool {
        self.state == SessionState::Subscribed
    }

    /// Whether the handshake has taken longer than `limit` seconds.
    pub fn handshake_expired(&self, now: u64, limit: u64) -> bool {
        !self.is_authorized() && now.saturating_sub(self.created_at) > limit
    }

    /// Whether the session has been silent for longer than `limit` seconds.
    pub fn idle_expired(&self, now: u64, limit: u64) -> bool {
        now.saturating_sub(self.last_activity) > limit
    }

    /// Count one request against the rate window.
    pub fn note_request(&mut self, now: u64, window: u64, max: u32) -> Result<(), PoolError> {
        if now.saturating_sub(self.window_start) >= window {
            self.window_start = now;
            self.requests_in_window = 0;
        }
        self.requests_in_window = self.requests_in_window.saturating_add(1);
        self.last_activity = now;
        if self.requests_in_window > max {
            return Err(PoolError::ResourceLimit {
                what: "requests_per_window",
                got: self.requests_in_window as usize,
                max: max as usize,
            });
        }
        Ok(())
    }

    /// Queue a server-initiated message, bounded by `max_queue`.
    pub fn push_outbound(&mut self, msg: Message, max_queue: usize) -> Result<(), PoolError> {
        if self.outbound.len() >= max_queue {
            return Err(PoolError::ResourceLimit {
                what: "outbound_queue",
                got: self.outbound.len() + 1,
                max: max_queue,
            });
        }
        self.outbound.push_back(msg);
        Ok(())
    }

    /// Take everything queued.
    pub fn drain_outbound(&mut self) -> Vec<Message> {
        self.outbound.drain(..).collect()
    }
}

/// Every live session, with the address, worker, and partition bookkeeping.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionTable {
    sessions: BTreeMap<u64, Session>,
    free_partitions: BTreeSet<u32>,
    partitions: u32,
    max_sessions: usize,
    max_per_addr: usize,
    max_per_worker: usize,
}

impl SessionTable {
    /// An empty table.
    pub fn new(
        partitions: u32,
        max_sessions: usize,
        max_per_addr: usize,
        max_per_worker: usize,
    ) -> SessionTable {
        let partitions = partitions.max(1);
        SessionTable {
            sessions: BTreeMap::new(),
            free_partitions: (0..partitions).collect(),
            partitions,
            max_sessions: max_sessions.max(1),
            max_per_addr: max_per_addr.max(1),
            max_per_worker: max_per_worker.max(1),
        }
    }

    /// Live sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }
    /// Whether no session is live.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
    /// How many partitions the nonce space is split into.
    pub fn partitions(&self) -> u32 {
        self.partitions
    }
    /// Every session, ascending by id.
    pub fn iter(&self) -> impl Iterator<Item = &Session> {
        self.sessions.values()
    }
    /// One session.
    pub fn get(&self, id: u64) -> Option<&Session> {
        self.sessions.get(&id)
    }
    /// One session, mutably.
    pub fn get_mut(&mut self, id: u64) -> Option<&mut Session> {
        self.sessions.get_mut(&id)
    }
    /// Live sessions from one address.
    pub fn count_addr(&self, addr: &str) -> usize {
        self.sessions.values().filter(|s| s.addr == addr).count()
    }
    /// Live sessions for one worker.
    pub fn count_worker(&self, worker: &str) -> usize {
        self.sessions
            .values()
            .filter(|s| s.worker.as_deref() == Some(worker))
            .count()
    }

    /// Open a session, enforcing the global and per-address caps.
    pub fn open(
        &mut self,
        id: u64,
        addr: &str,
        now: u64,
        share_target: U256,
    ) -> Result<&mut Session, PoolError> {
        if self.sessions.len() >= self.max_sessions {
            return Err(PoolError::ResourceLimit {
                what: "sessions",
                got: self.sessions.len() + 1,
                max: self.max_sessions,
            });
        }
        let from_addr = self.count_addr(addr);
        if from_addr >= self.max_per_addr {
            return Err(PoolError::ResourceLimit {
                what: "sessions_per_addr",
                got: from_addr + 1,
                max: self.max_per_addr,
            });
        }
        self.sessions
            .insert(id, Session::new(id, addr, now, share_target));
        Ok(self.sessions.get_mut(&id).expect("just inserted"))
    }

    /// Whether `worker` may open one more session under the duplicate-session
    /// policy (multiple rigs per worker name are allowed, up to the bound).
    pub fn may_authorize(&self, worker: &str, session: u64) -> Result<(), PoolError> {
        let existing = self
            .sessions
            .values()
            .filter(|s| s.id != session && s.worker.as_deref() == Some(worker))
            .count();
        if existing >= self.max_per_worker {
            return Err(PoolError::DuplicateSession {
                existing,
                max: self.max_per_worker,
            });
        }
        Ok(())
    }

    /// Assign the lowest free partition, deterministically.
    pub fn assign_partition(&mut self, id: u64) -> Result<NoncePartition, PoolError> {
        let index = match self.free_partitions.iter().next().copied() {
            Some(i) => i,
            None => {
                return Err(PoolError::ResourceLimit {
                    what: "partitions",
                    got: self.partitions as usize + 1,
                    max: self.partitions as usize,
                });
            }
        };
        let part = NoncePartition::new(index, self.partitions).ok_or(PoolError::ResourceLimit {
            what: "partitions",
            got: index as usize,
            max: self.partitions as usize,
        })?;
        self.free_partitions.remove(&index);
        match self.sessions.get_mut(&id) {
            Some(s) => {
                s.partition = Some(part);
                s.state = SessionState::Subscribed;
            }
            None => {
                self.free_partitions.insert(index);
                return Err(PoolError::UnknownSession { id });
            }
        }
        Ok(part)
    }

    /// Close a session and release its partition.
    pub fn close(&mut self, id: u64) -> Option<Session> {
        let s = self.sessions.remove(&id)?;
        if let Some(p) = s.partition {
            self.free_partitions.insert(p.index);
        }
        Some(s)
    }
}

// ---------------------------------------------------------------------------
// Session lifecycle on the pool
// ---------------------------------------------------------------------------

use super::Pool;

impl Pool {
    /// Open a session for a peer at `addr`, enforcing the connection caps.
    pub fn open_session(&mut self, addr: &str, now: u64) -> Result<u64, PoolError> {
        if self.is_stopping() {
            return Err(PoolError::ShuttingDown);
        }
        let id = self.next_session;
        let target = self.config.share_target;
        self.sessions.open(id, addr, now, target)?;
        self.next_session += 1;
        Ok(id)
    }

    /// Close a session, releasing its partition and retiring its jobs.
    pub fn close_session(&mut self, id: u64) {
        self.jobs.retire_session(id);
        self.sessions.close(id);
    }

    /// Count one request against a session's rate window.
    pub fn note_request(&mut self, id: u64, now: u64) -> Result<(), PoolError> {
        let window = self.config.limits.rate_window.as_secs().max(1);
        let max = self.config.limits.max_requests_per_window;
        let s = self
            .sessions
            .get_mut(id)
            .ok_or(PoolError::UnknownSession { id })?;
        s.note_request(now, window, max)
    }

    /// Accept a `Hello`, returning what the [`HelloAck`](Message::HelloAck)
    /// should carry.
    pub fn hello(&mut self, id: u64, agent: &str, now: u64) -> Result<Message, PoolError> {
        let network = self.config.network.to_byte();
        let chain_id = self.config.chain_id;
        let s = self
            .sessions
            .get_mut(id)
            .ok_or(PoolError::UnknownSession { id })?;
        s.agent = agent
            .chars()
            .take(super::protocol::MAX_STRING_LEN)
            .collect();
        s.last_activity = now;
        if s.state == SessionState::Connected {
            s.state = SessionState::Greeted;
        }
        Ok(Message::HelloAck {
            server_version: super::protocol::POOL_PROTOCOL_VERSION,
            capabilities: super::protocol::SERVER_CAPABILITIES,
            network,
            chain_id,
            session_id: id,
        })
    }

    /// Authenticate a worker on a session.
    ///
    /// Order of checks is deliberate: the throttle first (so a blocked address
    /// costs nothing), then the name, then the duplicate-session policy, then the
    /// constant-time credential comparison. A failure is never distinguishable
    /// between "no such worker" and "wrong secret".
    pub fn authorize(
        &mut self,
        id: u64,
        worker: &str,
        credential: &Credential,
        now: u64,
    ) -> Result<String, PoolError> {
        let limits = self.config.limits;
        let addr = match self.sessions.get(id) {
            Some(s) => s.addr.clone(),
            None => return Err(PoolError::UnknownSession { id }),
        };
        if let Some(retry_after_secs) = self.throttle.blocked_for(&addr, now) {
            return Err(PoolError::TooManyAuthFailures { retry_after_secs });
        }
        if credential.len() > limits.max_credential_bytes {
            return Err(PoolError::ResourceLimit {
                what: "credential_bytes",
                got: credential.len(),
                max: limits.max_credential_bytes,
            });
        }
        // The handshake has an order: greet, then authorize.
        match self.sessions.get(id).map(|s| s.state) {
            Some(SessionState::Connected) => return Err(PoolError::Unauthorized),
            None => return Err(PoolError::UnknownSession { id }),
            _ => {}
        }
        let name = canonical_worker_name(worker, limits.max_worker_name_len)
            .map_err(PoolError::InvalidWorkerName)?;
        self.sessions.may_authorize(&name, id)?;

        if !self.config.auth.verify(&name, credential) {
            self.throttle.record_failure(
                &addr,
                now,
                limits.max_auth_failures,
                limits.auth_backoff.as_secs().max(1),
            );
            return Err(PoolError::AuthenticationFailed);
        }
        self.throttle.record_success(&addr);
        self.accounting.note_session(&name, now);
        let s = self
            .sessions
            .get_mut(id)
            .ok_or(PoolError::UnknownSession { id })?;
        s.worker = Some(name.clone());
        s.last_activity = now;
        if s.state < SessionState::Authorized {
            s.state = SessionState::Authorized;
        }
        Ok(name)
    }

    /// Assign a search partition. Requires an authorized worker; idempotent for a
    /// session that already holds one.
    pub fn subscribe(&mut self, id: u64, now: u64) -> Result<NoncePartition, PoolError> {
        match self.sessions.get(id) {
            None => return Err(PoolError::UnknownSession { id }),
            Some(s) if !s.is_authorized() => return Err(PoolError::Unauthorized),
            Some(s) => {
                if let Some(p) = s.partition {
                    return Ok(p);
                }
            }
        }
        let part = self.sessions.assign_partition(id)?;
        if let Some(s) = self.sessions.get_mut(id) {
            s.last_activity = now;
        }
        Ok(part)
    }

    /// Close every session that overran the handshake or idle bound, returning
    /// the ids closed with the reason each was closed for.
    pub fn expire_sessions(&mut self, now: u64) -> Vec<(u64, PoolError)> {
        let handshake = self.config.limits.handshake_timeout.as_secs().max(1);
        let idle = self.config.limits.idle_timeout.as_secs().max(1);
        let doomed: Vec<(u64, PoolError)> = self
            .sessions
            .iter()
            .filter_map(|s| {
                if s.handshake_expired(now, handshake) {
                    Some((s.id, PoolError::HandshakeTimeout))
                } else if s.idle_expired(now, idle) {
                    Some((
                        s.id,
                        PoolError::ResourceLimit {
                            what: "idle_timeout",
                            got: now.saturating_sub(s.last_activity) as usize,
                            max: idle as usize,
                        },
                    ))
                } else {
                    None
                }
            })
            .collect();
        for (id, _) in &doomed {
            self.close_session(*id);
        }
        doomed
    }
}
