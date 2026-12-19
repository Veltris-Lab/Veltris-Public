//! Network and service hardening for every externally reachable listener
//! (Phase 119).
//!
//! **Hardening only — no consensus, protocol, or service semantics change here.**
//! Nothing in this module can make an invalid block valid, alter a wire format,
//! change an RPC answer, or move a chain. It decides one thing: *whether a
//! connection or request is allowed to exist at all*. Everything past that point
//! is the service's own, unchanged, code.
//!
//! ```text
//!    inbound socket
//!         │
//!         ▼
//!   Hardening::admit  ── shutting down? banned? throttled? capped?
//!         │  ConnectionGuard (RAII: releases the slot on any exit path)
//!         ▼
//!   the service's existing handler   ← untouched
//!         │
//!         ▼
//!   Hardening::note_offence / counters   ← observation only
//! ```
//!
//! # Additive by construction
//!
//! Every service keeps its original `bind` exactly as it was; hardening arrives
//! through a **new** `bind_hardened` constructor. A service built the old way
//! behaves byte-for-byte as before — which is what makes the existing suites for
//! body sync, relay, RPC, and the pool a regression proof rather than a hope.
//!
//! # Determinism
//!
//! Every decision is integer arithmetic over a caller-supplied clock: token
//! buckets hold milli-tokens and never touch floating point, the reputation
//! table decays by whole points per whole second, and eviction is lowest-score
//! then lowest-address. The same inputs always produce the same decisions.
//!
//! # Layout
//!
//! - [`limits`] — every bound, in one structure, validated once;
//! - [`buckets`] — the deterministic token bucket;
//! - [`reputation`] — peer scoring and **temporary** bans (nothing persisted);
//! - [`gate`] — the admission decision and its RAII guard;
//! - [`counters`] — observability;
//! - [`shutdown`] — stop, close, drain, join — in that order;
//! - [`logging`] — structured records that cannot carry a secret.

pub mod buckets;
pub mod counters;
pub mod deadline;
pub mod gate;
pub mod limits;
pub mod logging;
pub mod reputation;
pub mod shutdown;

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub use buckets::TokenBucket;
pub use counters::{CounterSnapshot, Counters};
pub use deadline::{DeadlineIo, Expiry, InboundDeadlines};
pub use gate::{AdmitError, ConnectionGuard};
pub use limits::HardeningLimits;
pub use logging::{EventKind, LogEvent, sanitize};
pub use reputation::{Offence, PeerRecord, Reputation};
pub use shutdown::{JoinReport, ShutdownCoordinator};

/// Which listener a hardening context belongs to. Used for labelling only.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum ServiceKind {
    /// The frozen header transport.
    FrozenHeaders,
    /// The block-body transport.
    BlockBodies,
    /// The transaction-relay transport.
    TxRelay,
    /// The JSON-RPC node API.
    JsonRpc,
    /// The mining-pool protocol.
    MiningPool,
}

impl ServiceKind {
    /// A stable snake_case label.
    pub fn label(self) -> &'static str {
        match self {
            ServiceKind::FrozenHeaders => "frozen_headers",
            ServiceKind::BlockBodies => "block_bodies",
            ServiceKind::TxRelay => "tx_relay",
            ServiceKind::JsonRpc => "json_rpc",
            ServiceKind::MiningPool => "mining_pool",
        }
    }
}

/// Everything the gate mutates, behind one lock.
#[derive(Debug)]
struct GateState {
    /// Connections currently held, globally.
    active: usize,
    /// Connections currently held, per address.
    per_ip: BTreeMap<IpAddr, usize>,
    /// The accept throttle.
    accepts: TokenBucket,
    /// Per-source-group accept throttles (H-4), bounded by `max_tracked_peers`.
    sources: BTreeMap<IpAddr, TokenBucket>,
    /// Per-address request buckets, bounded like the reputation table.
    requests: BTreeMap<IpAddr, TokenBucket>,
    /// Peer scores and temporary bans.
    reputation: Reputation,
}

/// A hardening context: one per listener.
#[derive(Debug)]
pub struct Hardening {
    service: ServiceKind,
    limits: HardeningLimits,
    origin: Instant,
    counters: Counters,
    shutdown: ShutdownCoordinator,
    state: Mutex<GateState>,
}

/// The shared handle a service holds.
pub type SharedHardening = Arc<Hardening>;

/// Experimental anonymous traffic consumes the same service-global capacity;
/// it never receives an invented source-IP bucket. Direct admission is unchanged.
#[cfg(feature = "experimental-ap1")]
pub struct AnonymousGlobalLease(Arc<Hardening>);
#[cfg(feature = "experimental-ap1")]
impl Drop for AnonymousGlobalLease {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.active = state.active.saturating_sub(1);
            self.0.counters.on_close();
        }
    }
}
#[cfg(feature = "experimental-ap1")]
impl Hardening {
    pub(crate) fn anonymous_global(self: &Arc<Self>) -> Result<AnonymousGlobalLease, AdmitError> {
        if self.is_stopping() {
            return Err(AdmitError::ShuttingDown);
        }
        let mut state = self.state.lock().map_err(|_| AdmitError::ShuttingDown)?;
        if state.active >= self.limits.max_connections {
            return Err(AdmitError::GlobalCap {
                active: state.active,
                max: self.limits.max_connections,
            });
        }
        state
            .accepts
            .take(1, self.now_ms())
            .map_err(|retry_after_ms| AdmitError::Throttled { retry_after_ms })?;
        state.active += 1;
        self.counters.on_accept();
        Ok(AnonymousGlobalLease(self.clone()))
    }
}

/// A safe, complete view of a service's hardening state.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HardeningSnapshot {
    /// Which listener.
    pub service: ServiceKind,
    /// Every counter.
    pub counters: CounterSnapshot,
    /// Peers currently tracked for scoring.
    pub tracked_peers: usize,
    /// Peers currently serving a temporary ban.
    pub banned_peers: usize,
    /// Distinct addresses currently connected.
    pub connected_addresses: usize,
    /// Accept tokens available right now.
    pub accept_tokens: u64,
    /// Whether a shutdown has been requested.
    pub shutting_down: bool,
}

impl Hardening {
    /// A context for `service` with `limits`, or the reason the limits are
    /// unusable. Validation happens **once, here**, so no decision path has to
    /// defend against a nonsensical bound.
    pub fn new(service: ServiceKind, limits: HardeningLimits) -> Result<Hardening, &'static str> {
        limits.validate()?;
        let now_ms = 0;
        Ok(Hardening {
            service,
            limits,
            origin: Instant::now(),
            counters: Counters::new(),
            shutdown: ShutdownCoordinator::new(limits.drain_deadline),
            state: Mutex::new(GateState {
                active: 0,
                per_ip: BTreeMap::new(),
                accepts: TokenBucket::new(limits.accept_burst, limits.accepts_per_sec, now_ms),
                sources: BTreeMap::new(),
                requests: BTreeMap::new(),
                reputation: Reputation::new(
                    limits.max_tracked_peers,
                    limits.ban_threshold,
                    limits.ban_duration_ms(),
                    limits.score_decay_per_sec,
                ),
            }),
        })
    }

    /// A shared context, or a panic-free error.
    pub fn shared(
        service: ServiceKind,
        limits: HardeningLimits,
    ) -> Result<SharedHardening, &'static str> {
        Ok(Arc::new(Hardening::new(service, limits)?))
    }

    /// A shared context with the default bounds for `service`.
    pub fn default_for(service: ServiceKind) -> SharedHardening {
        Arc::new(
            Hardening::new(service, HardeningLimits::default())
                .expect("the default limits are valid"),
        )
    }

    /// Which listener this is.
    pub fn service(&self) -> ServiceKind {
        self.service
    }
    /// The bounds in force.
    pub fn limits(&self) -> &HardeningLimits {
        &self.limits
    }
    /// The observability counters.
    pub fn counters(&self) -> &Counters {
        &self.counters
    }
    /// The shutdown coordinator.
    pub fn shutdown(&self) -> &ShutdownCoordinator {
        &self.shutdown
    }
    /// Whether a shutdown has been requested.
    pub fn is_stopping(&self) -> bool {
        self.shutdown.is_stopping()
    }

    /// Milliseconds since this context was created.
    ///
    /// The one impure edge: every decision function takes the clock as an
    /// argument, and this is what a live service passes. It is monotonic, so a
    /// wall-clock adjustment cannot mint tokens or shorten a ban.
    pub fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    // -- admission ---------------------------------------------------------

    /// Decide whether a connection from `ip` may exist.
    pub fn admit(self: &Arc<Self>, ip: IpAddr, now_ms: u64) -> Result<ConnectionGuard, AdmitError> {
        if self.is_stopping() {
            self.counters.on_reject(self.counters.shutdown_slot());
            return Err(AdmitError::ShuttingDown);
        }
        let mut state = match self.state.lock() {
            Ok(s) => s,
            // A poisoned gate must fail closed: refusing service is safe,
            // admitting without accounting is not.
            Err(_) => {
                self.counters.on_reject(self.counters.shutdown_slot());
                return Err(AdmitError::ShuttingDown);
            }
        };

        if let Some(remaining) = state.reputation.banned_for(&ip, now_ms) {
            self.counters.on_reject(self.counters.banned_slot());
            return Err(AdmitError::Banned {
                retry_after_ms: remaining,
            });
        }
        // Every refusal is decided before any accept token is spent, so a source
        // that is capped or throttled cannot drain the shared allowance (H-4).
        let held = state.per_ip.get(&ip).copied().unwrap_or(0);
        if held >= self.limits.max_connections_per_ip {
            self.counters.on_reject(self.counters.per_ip_slot());
            return Err(AdmitError::PerIpCap {
                active: held,
                max: self.limits.max_connections_per_ip,
            });
        }
        if state.active >= self.limits.max_connections {
            self.counters.on_reject(self.counters.capacity_slot());
            return Err(AdmitError::GlobalCap {
                active: state.active,
                max: self.limits.max_connections,
            });
        }
        let group = source_group(ip);
        let fresh = TokenBucket::new(
            self.limits.per_source_accept_burst,
            self.limits.per_source_accepts_per_sec,
            now_ms,
        );
        let mut source = state.sources.get(&group).copied().unwrap_or(fresh);
        if let Err(retry_after_ms) = source.take(1, now_ms) {
            self.counters.on_reject(self.counters.throttled_slot());
            return Err(AdmitError::Throttled { retry_after_ms });
        }
        if let Err(retry_after_ms) = state.accepts.take(1, now_ms) {
            // `source` is a copy: its token was never spent.
            self.counters.on_reject(self.counters.throttled_slot());
            return Err(AdmitError::Throttled { retry_after_ms });
        }
        // Both allowances held a token at the same instant; commit the source's.
        if !state.sources.contains_key(&group) {
            bound_sources(&mut state.sources, self.limits.max_tracked_peers, now_ms);
        }
        state.sources.insert(group, source);

        state.active += 1;
        *state.per_ip.entry(ip).or_insert(0) += 1;
        state.reputation.note_seen(ip, now_ms);
        drop(state);
        self.counters.on_accept();
        Ok(ConnectionGuard::new(Arc::clone(self), ip))
    }

    /// Release a connection's slots. Called by [`ConnectionGuard`] on drop.
    pub(crate) fn release_connection(&self, ip: IpAddr) {
        if let Ok(mut state) = self.state.lock() {
            state.active = state.active.saturating_sub(1);
            match state.per_ip.get_mut(&ip) {
                Some(n) if *n > 1 => *n -= 1,
                Some(_) => {
                    // The last connection from this address: drop the key so a
                    // long-lived service does not accumulate one entry per
                    // address that ever connected.
                    state.per_ip.remove(&ip);
                }
                None => {}
            }
        }
        self.counters.on_close();
    }

    /// Decide whether a request from `ip` may be served, costing `cost` tokens.
    pub fn allow_request(&self, ip: IpAddr, now_ms: u64, cost: u64) -> Result<(), AdmitError> {
        if self.is_stopping() {
            return Err(AdmitError::ShuttingDown);
        }
        let mut state = match self.state.lock() {
            Ok(s) => s,
            Err(_) => return Err(AdmitError::ShuttingDown),
        };
        if let Some(remaining) = state.reputation.banned_for(&ip, now_ms) {
            self.counters.on_request_rate_limited();
            return Err(AdmitError::Banned {
                retry_after_ms: remaining,
            });
        }
        let (burst, rate, cap) = (
            self.limits.request_burst,
            self.limits.requests_per_sec,
            self.limits.max_tracked_peers,
        );
        if !state.requests.contains_key(&ip) && state.requests.len() >= cap {
            evict_request_bucket(&mut state.requests, now_ms);
        }
        let bucket = state
            .requests
            .entry(ip)
            .or_insert_with(|| TokenBucket::new(burst, rate, now_ms));
        match bucket.take(cost, now_ms) {
            Ok(()) => {
                drop(state);
                self.counters.on_request_admitted();
                Ok(())
            }
            Err(retry_after_ms) => {
                drop(state);
                self.counters.on_request_rate_limited();
                Err(AdmitError::RateLimited { retry_after_ms })
            }
        }
    }

    /// Check a bounded queue before pushing to it.
    pub fn allow_queue(&self, depth: usize) -> Result<(), AdmitError> {
        if depth >= self.limits.max_queue_depth {
            self.counters.on_queue_rejection();
            return Err(AdmitError::QueueFull {
                depth,
                max: self.limits.max_queue_depth,
            });
        }
        Ok(())
    }

    /// Whether one more worker may be started.
    pub fn allow_worker(&self) -> bool {
        (self.counters.active_workers() as usize) < self.limits.max_workers
    }

    /// Whether a declared message length is acceptable. Call **before**
    /// allocating the buffer.
    pub fn allow_message(&self, declared: usize) -> Result<(), AdmitError> {
        if declared > self.limits.max_message_bytes {
            self.counters.note_oversized();
            return Err(AdmitError::QueueFull {
                depth: declared,
                max: self.limits.max_message_bytes,
            });
        }
        Ok(())
    }

    // -- reputation --------------------------------------------------------

    /// Record misbehaviour. Returns `true` if it just earned a temporary ban.
    pub fn note_offence(&self, ip: IpAddr, offence: Offence) -> bool {
        match offence {
            Offence::MalformedPacket | Offence::InvalidOrdering | Offence::DuplicateHandshake => {
                self.counters.note_malformed()
            }
            Offence::OversizedPacket => self.counters.note_oversized(),
            Offence::ProtocolMismatch => self.counters.note_protocol_mismatch(),
            Offence::Timeout => self.counters.note_peer_timeout(),
            Offence::RateAbuse | Offence::Spam | Offence::AbruptDisconnect => {}
        }
        let now_ms = self.now_ms();
        let banned = match self.state.lock() {
            Ok(mut s) => s.reputation.note(ip, offence, now_ms),
            Err(_) => false,
        };
        if banned {
            self.counters.on_ban();
        }
        banned
    }

    /// Milliseconds of ban remaining for `ip`, if any.
    pub fn banned_for(&self, ip: &IpAddr, now_ms: u64) -> Option<u64> {
        self.state.lock().ok()?.reputation.banned_for(ip, now_ms)
    }

    /// The live score for `ip`.
    pub fn peer_score(&self, ip: &IpAddr, now_ms: u64) -> u32 {
        match self.state.lock() {
            Ok(s) => s.reputation.score(ip, now_ms),
            Err(_) => 0,
        }
    }

    /// Drop expired reputation records and idle request buckets.
    pub fn prune(&self, now_ms: u64) {
        if let Ok(mut s) = self.state.lock() {
            s.reputation.prune(now_ms);
            let cap = self.limits.max_tracked_peers;
            while s.requests.len() > cap {
                evict_request_bucket(&mut s.requests, now_ms);
            }
            // A full source bucket is exactly what a new one would be.
            s.sources.retain(|_, b| b.available(now_ms) < b.capacity());
        }
    }

    // -- views -------------------------------------------------------------

    /// A safe, complete view of this context.
    pub fn snapshot(&self, now_ms: u64) -> HardeningSnapshot {
        let (tracked, banned, addresses, tokens) = match self.state.lock() {
            Ok(s) => (
                s.reputation.len(),
                s.reputation
                    .iter()
                    .filter(|(_, r)| r.banned_until_ms > now_ms)
                    .count(),
                s.per_ip.len(),
                s.accepts.available(now_ms),
            ),
            Err(_) => (0, 0, 0, 0),
        };
        HardeningSnapshot {
            service: self.service,
            counters: self.counters.snapshot(),
            tracked_peers: tracked,
            banned_peers: banned,
            connected_addresses: addresses,
            accept_tokens: tokens,
            shutting_down: self.is_stopping(),
        }
    }

    /// A structured record for `kind`, already labelled with this service.
    pub fn event(&self, kind: EventKind, reason: &'static str) -> LogEvent {
        LogEvent::new(self.service, kind, reason)
    }
}

/// End a connection's hardening bookkeeping: stop tracking its socket, then
/// release its slots.
///
/// Every hardened accept loop calls exactly this, so the release path is written
/// once. Dropping the guard is what frees the global and per-address slots; it is
/// spelled out rather than left implicit because the order matters — unregister
/// first, so shutdown can never try to close a socket whose handler has already
/// returned.
pub fn release_connection(
    hardening: Option<SharedHardening>,
    ticket: Option<u64>,
    guard: Option<ConnectionGuard>,
) {
    if let (Some(h), Some(t)) = (&hardening, ticket) {
        h.shutdown().unregister(t);
    }
    drop(guard);
}

/// Drop the least useful request bucket: the one with the most tokens (the least
/// recently active), ties broken by address. Deterministic.
/// The source group an address is throttled as (H-4): an IPv4 address on its
/// own, or the /64 an IPv6 address belongs to. An IPv4-mapped IPv6 address is
/// its IPv4 address, so a dual-stack listener does not lump every IPv4 peer
/// into one /64.
pub fn source_group(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let prefix = u128::from(v6) & !((1u128 << 64) - 1);
                IpAddr::V6(std::net::Ipv6Addr::from(prefix))
            }
        },
    }
}

/// Make room for one more source bucket within `cap` (H-4). Full buckets go
/// first — dropping one loses nothing, since a new one starts full — then the
/// fullest remaining one (ties: the highest group), which gives back the fewest
/// tokens if that source returns. Eviction never touches the global accept
/// throttle, which keeps bounding admissions whatever this table holds.
fn bound_sources(map: &mut BTreeMap<IpAddr, TokenBucket>, cap: usize, now_ms: u64) {
    if map.len() < cap {
        return;
    }
    map.retain(|_, b| b.available(now_ms) < b.capacity());
    while map.len() >= cap {
        evict_request_bucket(map, now_ms);
    }
}

fn evict_request_bucket(map: &mut BTreeMap<IpAddr, TokenBucket>, now_ms: u64) {
    let victim = map
        .iter()
        .max_by_key(|(k, b)| (b.available(now_ms), **k))
        .map(|(k, _)| *k);
    if let Some(v) = victim {
        map.remove(&v);
    }
}

#[cfg(test)]
mod tests;
