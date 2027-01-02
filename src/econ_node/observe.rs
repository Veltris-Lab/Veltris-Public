//! The read-only operator surface (Phase 126, milestone 2).
//!
//! Three endpoints — `/health`, `/status`, `/metrics` — over HTTP, for liveness
//! checks and monitoring. It is deliberately the smallest thing that lets an
//! operator answer "is this node alive, and is it keeping up?".
//!
//! # What this is not
//!
//! **There is no administrative surface here.** No method spends coins, imports a
//! key, signs anything, or stops the node. The handle below can reach the chain
//! and the mempool and nothing else — not the wallet, not the block-template
//! builder. That is enforced by what [`ObserveHandle`] holds, not by a check
//! somewhere that could be forgotten: there is no path from this module to a
//! private key, because it has no reference to one.
//!
//! The node's wallet balance is therefore **not** reported. It is the node's own
//! money, it is nobody's business but the operator's, and a scrape target is
//! exactly the wrong place to publish it. The index height is likewise absent:
//! the explorer is owned by the node's own loop, and inventing a second copy of
//! it here to report is precisely the kind of parallel state that drifts.
//!
//! # One authoritative state
//!
//! [`ObserveHandle`] holds `Arc` clones of the node's *own* chain and mempool
//! mutexes — the same allocations, not copies. Every reading is taken from the
//! live node. Nothing is cached, so nothing can go stale.
//!
//! # Locks are never held across a socket
//!
//! [`ObserveHandle::observe`] takes each lock, copies out primitives, and
//! releases before returning. Rendering and writing the response happen with no
//! lock held. This is the discipline Phase 123 established when a chain lock held
//! across peer I/O stalled the whole node (finding F-1), and Phase 125 repeated
//! for the mining grind. A monitoring endpoint that held the chain lock while
//! writing to a slow scraper would reintroduce exactly that defect, from a new
//! direction, and it would be found in production rather than here.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use crate::econ_chain::EconomicChain;
use crate::econ_mempool::Mempool;
use crate::net_hardening::SharedHardening;

/// Default number of request workers. Monitoring is low-rate; two is plenty and
/// keeps the thread cost of enabling this near zero.
pub const DEFAULT_WORKERS: usize = 2;

/// Facts that cannot change while a node runs, captured once at bind time.
#[derive(Clone, Debug)]
pub struct Facts {
    /// The network identifier.
    pub network: &'static str,
    /// The build this node is running — [`crate::BUILD_VERSION`].
    ///
    /// Reported because an upgrade is not finished when the file is replaced, it
    /// is finished when the running process says so, and because a fleet halfway
    /// through an upgrade is otherwise indistinguishable from one that finished.
    pub version: &'static str,
    /// Genesis identity, hex.
    pub genesis: String,
    /// How many peers are configured, across both transports.
    pub peers_configured: usize,
    /// The bound header+body address, if that listener runs.
    pub p2p: Option<String>,
    /// The bound relay address, if that listener runs.
    pub relay: Option<String>,
}

/// Live synchronization counters: what the node has actually completed.
///
/// These exist because nothing else in a reading moves when synchronization
/// works. At height 0, with the bootstrap not mining, a *successful* header
/// pull returns `Headers(count = 0)` and leaves height, tip, issuance and
/// mempool exactly as they were; `connections` counts inbound sessions only,
/// so an outbound dialler never appears there, and `peers` counts configured
/// endpoints rather than live ones. An operator had no way to tell a working
/// node from a silent one short of attempting a payment. These counters are
/// that missing signal, and nothing else about the node changes.
///
/// Both are monotonic and count *completed work*, never attempts. Both may
/// undercount; neither can overcount. That asymmetry is deliberate: a
/// non-zero reading is evidence that the thing happened, while a zero
/// reading is not by itself proof that it did not.
#[derive(Debug)]
pub struct SyncCounters {
    started: Instant,
    header_pulls_answered: std::sync::atomic::AtomicU64,
    relay_sessions_completed: std::sync::atomic::AtomicU64,
    /// Relay peer sessions that ended in a transport failure. Monotonic.
    relay_sessions_failed: std::sync::atomic::AtomicU64,
    /// Configured relay peers skipped by the cooldown in the LAST sweep. A
    /// gauge, not a counter: it is stored, not added to.
    relay_peers_cooling: std::sync::atomic::AtomicU64,
    /// Node uptime in milliseconds when a peer last answered; `u64::MAX` = never.
    last_answer_uptime_ms: std::sync::atomic::AtomicU64,
}

impl Default for SyncCounters {
    fn default() -> SyncCounters {
        SyncCounters::new()
    }
}

impl SyncCounters {
    /// A zeroed set, on a node that has not yet heard from any peer.
    pub fn new() -> SyncCounters {
        SyncCounters {
            started: Instant::now(),
            header_pulls_answered: std::sync::atomic::AtomicU64::new(0),
            relay_sessions_completed: std::sync::atomic::AtomicU64::new(0),
            relay_sessions_failed: std::sync::atomic::AtomicU64::new(0),
            relay_peers_cooling: std::sync::atomic::AtomicU64::new(0),
            last_answer_uptime_ms: std::sync::atomic::AtomicU64::new(u64::MAX),
        }
    }

    /// One header *pull* that received at least one well-formed `Headers`
    /// reply.
    ///
    /// This counts pulls, not reply messages. `pull_headers_target` may make
    /// several request/response rounds inside a single session and reports
    /// one `answered` flag for the whole pull, so a pull that answered ten
    /// times still adds one.
    ///
    /// What it does and does not imply:
    ///
    /// - A peer replying `Reject` -- including `UnknownChain`, which is what
    ///   a peer on a different genesis sends -- takes the `_ =>` arm in
    ///   `pull_headers_target` and sets `failed`, never `answered`. So this
    ///   counter moves only for a peer that agreed on the chain and sent real
    ///   `Headers` frames.
    /// - An **empty** `Headers` reply does count: `answered` is set before the
    ///   `headers.is_empty()` break. That is the height-0 case.
    /// - `answered` and `failed` are not mutually exclusive. A pull that
    ///   answers and then breaks mid-session reports both, and is counted
    ///   here. That is still a genuine well-formed `Headers` response, which
    ///   is exactly what this counter claims -- and all it claims.
    ///
    /// Called where the node already records `last_peer_answered`, so the two
    /// cannot drift apart.
    pub(super) fn on_header_pull_answered(&self) {
        self.header_pulls_answered
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.last_answer_uptime_ms.store(
            self.started.elapsed().as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// Add the relay peer sessions a sweep completed without a transport
    /// failure.
    ///
    /// Scope: one sweep of `relay_transactions_targets` visits every
    /// configured relay peer, up to `cfg.max_rounds` times, and counts each
    /// peer session that returned `failed == false`. A single sweep can
    /// therefore add more than one.
    ///
    /// Undercount: a sweep that aborts with `NodeError::Unavailable` returns
    /// `Err`, so its whole tally is discarded and sessions that genuinely
    /// completed before the abort are never counted. The same applies if a
    /// later step in the relay round fails before this is called. The counter
    /// can therefore lag reality -- but it can never report a session that
    /// did not complete, which is the direction that matters for evidence.
    ///
    /// A sweep in which every peer failed reports 0, which must not move the
    /// total; that is the property the focused tests pin down.
    pub(super) fn add_relay_sessions(&self, n: u64) {
        if n > 0 {
            self.relay_sessions_completed
                .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Header pulls that received at least one well-formed `Headers` reply.
    pub fn header_pulls_answered(&self) -> u64 {
        self.header_pulls_answered
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Add the relay peer sessions a sweep ended in a transport failure, and
    /// record how many configured relay peers that sweep skipped because they
    /// were still cooling down.
    ///
    /// WHY THIS EXISTS. A failed relay session starts a `PEER_COOLDOWN` (60 s,
    /// H-5) during which `relay_transactions_targets` skips the peer with a bare
    /// `continue`: no dial, no error, `relay_once` returns `Ok(0)`, and the
    /// node's own loop discards even that with `unwrap_or(0)`. So a node whose
    /// only relay peer failed once goes completely silent for a minute and
    /// reports nothing at all — indistinguishable, from outside and from the
    /// log, from a node with nothing to relay. Run 51988259720 was exactly that
    /// state and took four investigation cycles, because the state was not
    /// observable anywhere.
    ///
    /// `failed` is monotonic and can undercount for the same reasons
    /// [`Self::add_relay_sessions`] can. `cooling` is a gauge and is stored
    /// rather than added, so it always describes the most recent sweep; it is
    /// stored even when zero, because "no longer cooling" is the reading that
    /// says the condition cleared.
    pub(super) fn add_relay_failures(&self, failed: u64, cooling: u64) {
        if failed > 0 {
            self.relay_sessions_failed
                .fetch_add(failed, std::sync::atomic::Ordering::Relaxed);
        }
        self.relay_peers_cooling
            .store(cooling, std::sync::atomic::Ordering::Relaxed);
    }

    /// Relay peer sessions that completed without a transport failure.
    pub fn relay_sessions_completed(&self) -> u64 {
        self.relay_sessions_completed
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Relay peer sessions that ended in a transport failure.
    pub fn relay_sessions_failed(&self) -> u64 {
        self.relay_sessions_failed
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Configured relay peers the last sweep skipped as still cooling down.
    pub fn relay_peers_cooling(&self) -> u64 {
        self.relay_peers_cooling
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Milliseconds since a peer last answered; `None` if none ever has.
    pub fn since_last_answer_ms(&self) -> Option<u64> {
        let at = self
            .last_answer_uptime_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        if at == u64::MAX {
            return None;
        }
        Some((self.started.elapsed().as_millis() as u64).saturating_sub(at))
    }

    /// Whether a peer sent a well-formed `Headers` reply within the last
    /// `send::FRESHNESS_SECS`.
    ///
    /// **This is not a claim of send readiness.** `send_readiness` refuses for
    /// reasons beyond staleness -- notably when no peers are configured at all
    /// -- and may grow further conditions. This reports the recent-valid-
    /// `Headers` half only, and nothing else should be read into it.
    ///
    /// Freshness boundary, stated rather than papered over: `send_readiness`
    /// compares an `Instant` directly, while this compares milliseconds
    /// recorded from the same monotonic clock. The two can disagree only
    /// within the final millisecond of the window, and only because they are
    /// sampled at different moments. The send path is deliberately left
    /// untouched, so no send decision depends on this method and the
    /// difference cannot affect whether a transaction goes out.
    pub fn synchronized(&self) -> bool {
        self.since_last_answer_ms()
            .is_some_and(|ms| ms <= super::send::FRESHNESS_SECS * 1000)
    }
}

/// A cloneable read-only view of a running node.
///
/// Holds the node's own `Arc`s, so a reading is never a copy of a copy.
#[derive(Clone)]
pub struct ObserveHandle {
    /// Live synchronization counters, written by the node's own loop.
    sync: Arc<SyncCounters>,
    chain: Arc<Mutex<EconomicChain>>,
    mempool: Arc<Mutex<Mempool>>,
    /// The *peer* listeners' counters. The observe listener's own connections
    /// are deliberately excluded: `connections` means peers, and folding
    /// monitoring traffic into it would make the number mean nothing.
    peer_hardening: Vec<SharedHardening>,
    facts: Facts,
    started: Instant,
}

impl ObserveHandle {
    /// Build a view over a node's own state.
    pub fn new(
        sync: Arc<SyncCounters>,
        chain: Arc<Mutex<EconomicChain>>,
        mempool: Arc<Mutex<Mempool>>,
        peer_hardening: Vec<SharedHardening>,
        facts: Facts,
        started: Instant,
    ) -> ObserveHandle {
        ObserveHandle {
            sync,
            chain,
            mempool,
            peer_hardening,
            facts,
            started,
        }
    }

    /// Take one reading.
    ///
    /// Returns `None` when a lock is poisoned — a previous holder panicked, and
    /// the node is not in a state worth reporting numbers about. `/health`
    /// turns that into a 503, which is the honest answer.
    pub fn observe(&self) -> Option<Observation> {
        let sampled = Instant::now();
        // Chain: lock, copy four primitives, release.
        let (height, tip, issuance) = {
            let chain = self.chain.lock().ok()?;
            let t = chain.economic_tip();
            (t.height, hex::encode(t.hash), t.cumulative_issuance)
        };
        // Mempool: separate lock, separate short hold. Never both at once —
        // taking two locks together is how a lock order gets invented by
        // accident.
        let mempool_txs = {
            let m = self.mempool.lock().ok()?;
            m.len()
        };
        let connections: u64 = self
            .peer_hardening
            .iter()
            .map(|h| h.counters().active_connections())
            .sum();
        Some(Observation {
            synchronized: self.sync.synchronized(),
            last_peer_answered_secs: self.sync.since_last_answer_ms().map(|ms| ms / 1000),
            header_pulls_answered: self.sync.header_pulls_answered(),
            relay_sessions_completed: self.sync.relay_sessions_completed(),
            relay_sessions_failed: self.sync.relay_sessions_failed(),
            relay_peers_cooling: self.sync.relay_peers_cooling(),
            network: self.facts.network,
            version: self.facts.version,
            genesis: self.facts.genesis.clone(),
            height,
            tip,
            issuance,
            mempool_txs,
            peers_configured: self.facts.peers_configured,
            connections,
            uptime_secs: self.started.elapsed().as_secs(),
            p2p: self.facts.p2p.clone(),
            relay: self.facts.relay.clone(),
            hashes_attempted: crate::block_template::mining_progress::attempted(),
            sample_micros: sampled.elapsed().as_micros().min(u64::MAX as u128) as u64,
        })
    }
}

/// One reading of a node, taken at a moment and owned by the reader.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Observation {
    /// The network identifier.
    pub network: &'static str,
    /// The build this node is running.
    pub version: &'static str,
    /// Genesis identity, hex.
    pub genesis: String,
    /// Active economic height.
    pub height: u64,
    /// Active economic tip, hex.
    pub tip: String,
    /// Coins issued so far, in Stardust.
    pub issuance: u64,
    /// Transactions in the mempool.
    pub mempool_txs: usize,
    /// Peers named in the configuration, across both transports.
    pub peers_configured: usize,
    /// Inbound peer connections currently held open.
    pub connections: u64,
    /// Seconds since this node started.
    pub uptime_secs: u64,
    /// Whether a peer sent a well-formed `Headers` reply within the send
    /// freshness window. Not a claim of full send readiness.
    pub synchronized: bool,
    /// Seconds since a peer last answered a header pull; `None` if none has.
    pub last_peer_answered_secs: Option<u64>,
    /// Header pulls that received at least one well-formed `Headers` reply,
    /// empty replies included. Not a count of reply messages.
    pub header_pulls_answered: u64,
    /// Relay peer sessions that completed without a transport failure.
    pub relay_sessions_completed: u64,
    /// Relay peer sessions that ended in a transport failure.
    pub relay_sessions_failed: u64,
    /// Configured relay peers the last sweep skipped as still cooling down
    /// after a failed session. Non-zero means this node is NOT relaying with
    /// that many of its peers right now, and will not try again until the
    /// cooldown expires.
    pub relay_peers_cooling: u64,
    /// Bound header+body address, if that listener runs.
    pub p2p: Option<String>,
    /// Bound relay address, if that listener runs.
    pub relay: Option<String>,
    /// How long taking this reading cost, including both lock holds. Reported
    /// because a monitoring endpoint that is itself expensive is a problem, and
    /// an operator should be able to see it rather than infer it.
    /// Nonces this node's process has tried since it started, so a
    /// participant can see that mining is actually doing work.
    ///
    /// IT IS THE PROCESS'S TOTAL, NOT ONE SEARCH'S. `mining_progress` keeps a
    /// single process-global counter, which for a node process is exactly its
    /// own mining -- but anything that mines twice in one process sees both.
    /// That distinction IS S-47: an instrument read this counter as though it
    /// were its own search's and measured 425 hashes against a budget of 250.
    /// Reported here as a TOTAL with the rate left to the reader, so nothing
    /// downstream can mistake it for a measurement of a single attempt.
    pub hashes_attempted: u64,
    pub sample_micros: u64,
}

fn quote(s: &str) -> String {
    // Every string rendered here is hex, an address, or a fixed identifier —
    // but escaping is cheap and a hand-rolled JSON writer that assumes its
    // inputs are clean is a defect waiting for the one input that is not.
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A Prometheus label value. The exposition format escapes exactly three
/// things — backslash, double quote, and newline — and nothing else.
fn label(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

fn opt(v: &Option<String>) -> String {
    match v {
        Some(s) => quote(s),
        None => "null".to_string(),
    }
}

impl Observation {
    /// `/status` — the whole reading, as JSON.
    pub fn status_json(&self) -> String {
        format!(
            concat!(
                "{{\"network\":{},\"version\":{},\"genesis\":{},\"height\":{},\"tip\":{},",
                "\"issuance\":{},\"mempool_txs\":{},\"peers_configured\":{},",
                "\"connections\":{},\"uptime_secs\":{},\"p2p\":{},\"relay\":{},",
                "\"synchronized\":{},\"last_peer_answered_secs\":{},",
                "\"header_pulls_answered\":{},\"relay_sessions_completed\":{},",
                "\"relay_sessions_failed\":{},\"relay_peers_cooling\":{},",
                "\"hashes_attempted\":{},\"sample_micros\":{}}}"
            ),
            quote(self.network),
            quote(self.version),
            quote(&self.genesis),
            self.height,
            quote(&self.tip),
            self.issuance,
            self.mempool_txs,
            self.peers_configured,
            self.connections,
            self.uptime_secs,
            opt(&self.p2p),
            opt(&self.relay),
            self.synchronized,
            self.last_peer_answered_secs
                .map(|n| n.to_string())
                .unwrap_or_else(|| String::from("null")),
            self.header_pulls_answered,
            self.relay_sessions_completed,
            self.relay_sessions_failed,
            self.relay_peers_cooling,
            self.hashes_attempted,
            self.sample_micros,
        )
    }

    /// `/metrics` — Prometheus text exposition, version 0.0.4.
    ///
    /// Every series carries `HELP` and `TYPE`, because a metric whose meaning
    /// lives only in someone's head gets misread the first time it matters.
    pub fn metrics_text(&self) -> String {
        let mut out = String::with_capacity(1024);
        // The `_info` convention: a gauge fixed at 1 whose labels carry the
        // facts. Version as a *label* rather than a value is what lets a
        // dashboard group a fleet by build and see a partial upgrade — a
        // numeric `veltris_version` could not, because a version is not a
        // number.
        out.push_str(
            "# HELP veltris_build_info Build and network identity of this node.\n\
             # TYPE veltris_build_info gauge\n",
        );
        out.push_str(&format!(
            "veltris_build_info{{version=\"{}\",network=\"{}\",genesis=\"{}\"}} 1\n",
            label(self.version),
            label(self.network),
            label(&self.genesis),
        ));
        let mut gauge = |name: &str, help: &str, value: u64| {
            out.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}\n"
            ));
        };
        gauge(
            "veltris_chain_height",
            "Active economic chain height.",
            self.height,
        );
        gauge(
            "veltris_chain_issuance_stardust",
            "Coins issued so far, in Stardust.",
            self.issuance,
        );
        gauge(
            "veltris_mempool_transactions",
            "Transactions currently in the mempool.",
            self.mempool_txs as u64,
        );
        gauge(
            "veltris_peers_configured",
            "Peers named in the configuration, across both transports.",
            self.peers_configured as u64,
        );
        gauge(
            "veltris_peer_connections_active",
            "Inbound peer connections currently held open.",
            self.connections,
        );
        gauge(
            "veltris_uptime_seconds",
            "Seconds since this node started.",
            self.uptime_secs,
        );
        gauge(
            "veltris_observe_sample_microseconds",
            "Cost of taking one reading, including lock holds.",
            self.sample_micros,
        );
        // A gauge, and it must be emitted before the counter closure below takes
        // its own mutable borrow of `out`.
        gauge(
            "veltris_relay_peers_cooling",
            "Configured relay peers the last sweep skipped because a previous session failed and their cooldown has not expired. Non-zero means this node is not relaying with that many peers right now.",
            self.relay_peers_cooling,
        );
        // Counters, not gauges: these only ever increase, and a dashboard that
        // rates them needs the TYPE line to say so.
        let mut counter = |name: &str, help: &str, value: u64| {
            out.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} counter\n{name} {value}\n"
            ));
        };
        counter(
            "veltris_header_pulls_answered_total",
            "Header pulls that received at least one well-formed Headers reply, empty replies included. Counts pulls, not reply messages; a Reject never counts.",
            self.header_pulls_answered,
        );
        counter(
            "veltris_relay_sessions_completed_total",
            "Relay peer sessions that completed without a transport failure. May undercount when a sweep aborts; never counts a session that did not complete.",
            self.relay_sessions_completed,
        );
        counter(
            "veltris_relay_sessions_failed_total",
            "Relay peer sessions that ended in a transport failure. Each one starts a 60-second cooldown during which that peer is skipped without being dialled.",
            self.relay_sessions_failed,
        );
        out
    }
}

/// `/health` for a node that answered.
pub const HEALTH_OK: &str = "{\"status\":\"ok\"}";
/// `/health` for a node whose state could not be read.
pub const HEALTH_UNAVAILABLE: &str = "{\"status\":\"unavailable\"}";

/// What a request should be answered with: status code, content type, body.
pub struct Reply {
    /// HTTP status.
    pub code: u16,
    /// `Content-Type` value.
    pub content_type: &'static str,
    /// The body.
    pub body: String,
}

const JSON: &str = "application/json";
const TEXT: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Route one request. Pure: no I/O, no locks — the reading is already taken.
///
/// Split out from the server so every routing rule is testable without a socket.
pub fn route(method: &str, path: &str, reading: Option<&Observation>) -> Reply {
    // Ignore any query string: `/metrics?foo=1` is the same resource.
    let path = path.split('?').next().unwrap_or(path);
    if method != "GET" && method != "HEAD" {
        return Reply {
            code: 405,
            content_type: JSON,
            body: "{\"error\":\"method not allowed\"}".to_string(),
        };
    }
    match (path, reading) {
        ("/health", Some(_)) => Reply {
            code: 200,
            content_type: JSON,
            body: HEALTH_OK.to_string(),
        },
        // A node whose lock is poisoned is not healthy, and saying so is the
        // entire value of a health endpoint.
        ("/health", None) => Reply {
            code: 503,
            content_type: JSON,
            body: HEALTH_UNAVAILABLE.to_string(),
        },
        ("/status", Some(o)) => Reply {
            code: 200,
            content_type: JSON,
            body: o.status_json(),
        },
        ("/metrics", Some(o)) => Reply {
            code: 200,
            content_type: TEXT,
            body: o.metrics_text(),
        },
        ("/status" | "/metrics", None) => Reply {
            code: 503,
            content_type: JSON,
            body: HEALTH_UNAVAILABLE.to_string(),
        },
        _ => Reply {
            code: 404,
            content_type: JSON,
            body: "{\"error\":\"not found\"}".to_string(),
        },
    }
}

/// The HTTP reason phrase for a code this surface actually returns.
///
/// A fixed table rather than a crate: these five are the only codes [`route`]
/// produces, and a reason phrase that came from a client would be a reflection
/// of attacker bytes into a response line.
fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

pub struct ObserveServer {
    addr: SocketAddr,
    listener: Arc<std::net::TcpListener>,
    shutdown: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    hardening: SharedHardening,
    live: Arc<std::sync::atomic::AtomicUsize>,
}

impl ObserveServer {
    /// Bind on `addr` (port `0` lets the OS choose) behind a hardening context.
    ///
    /// There is no unhardened constructor. A listener a node exposes always has
    /// a gate in front of it, which is the rule the rest of the node already
    /// follows.
    pub fn bind_hardened(
        handle: ObserveHandle,
        addr: &str,
        workers: usize,
        hardening: SharedHardening,
    ) -> io::Result<ObserveServer> {
        ObserveServer::bind_with_bounds(
            handle,
            addr,
            workers,
            hardening,
            crate::econ_rpc::transport::Bounds::observer(),
        )
    }

    /// Bind with explicit transport bounds, for tests that need a short deadline
    /// or a small occupancy limit.
    pub fn bind_with_bounds(
        handle: ObserveHandle,
        addr: &str,
        workers: usize,
        hardening: SharedHardening,
        bounds: crate::econ_rpc::transport::Bounds,
    ) -> io::Result<ObserveServer> {
        use crate::econ_rpc::transport;

        let listener = std::net::TcpListener::bind(addr)?;
        let bound = listener.local_addr()?;
        let listener = Arc::new(listener);
        let shutdown = Arc::new(AtomicBool::new(false));
        let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let mut handles = Vec::with_capacity(workers.max(1));
        for _ in 0..workers.max(1) {
            let listener = Arc::clone(&listener);
            let shutdown = Arc::clone(&shutdown);
            let live = Arc::clone(&live);
            let hardening = hardening.clone();
            let handle = handle.clone();
            handles.push(std::thread::spawn(move || {
                hardening.counters().worker_started();
                let _ = transport::accept_loop(
                    &listener,
                    &shutdown,
                    bounds.max_live,
                    &live,
                    |stream, peer, permit| {
                        serve_connection(stream, peer, &handle, &hardening, bounds);
                        drop(permit);
                    },
                );
                hardening.counters().worker_exited();
            }));
        }
        Ok(ObserveServer {
            addr: bound,
            listener,
            shutdown,
            workers: handles,
            hardening,
            live,
        })
    }

    /// The bound address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The hardening context in front of this listener.
    pub fn hardening(&self) -> &SharedHardening {
        &self.hardening
    }

    /// How many connections are being served right now.
    pub fn live_connections(&self) -> usize {
        crate::econ_rpc::transport::Permit::live(&self.live)
    }

    /// Stop admitting and **join every worker**.
    ///
    /// Joining matters more here than it looks: each worker holds an
    /// [`ObserveHandle`], and therefore an `Arc` of the node's chain. A node's
    /// shutdown waits for `Arc::strong_count(chain) == 1` before it persists,
    /// so a worker that outlived this call would make that wait time out and
    /// the data directory would not be released. Returning from here means
    /// every handle is dropped.
    ///
    /// No poke and no `unblock`. Each worker polls its accept with a short
    /// timeout, so setting the flag is sufficient and the join is bounded by one
    /// poll interval. The old transport needed one fake request per worker
    /// because a parked `recv` was not reliably released — and a shutdown that
    /// depends on a request being served is a shutdown that cannot be tested.
    pub fn shutdown(self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.hardening.shutdown().request_stop();
        for w in self.workers {
            let _ = w.join();
        }
        drop(self.listener);
    }
}

/// Serve one observer connection, from bounded read to response, then close.
///
/// Ordering is deliberate: the rate limit is decided **from the peer address
/// alone, before a single byte is read**. Under `tiny_http` it could not be —
/// the limiter ran after `recv()`, and `recv()` only pops a request that a
/// pool thread had already finished parsing, so a stalled connection was
/// consumed *before* the limiter ever saw it and `note_dropped_request` never
/// fired. The attack was invisible to this service's own counters.
fn serve_connection(
    mut stream: std::net::TcpStream,
    peer: SocketAddr,
    handle: &ObserveHandle,
    hardening: &SharedHardening,
    bounds: crate::econ_rpc::transport::Bounds,
) {
    use crate::econ_rpc::transport;

    let started = Instant::now();

    // Admission, before any read.
    if hardening
        .allow_request(peer.ip(), hardening.now_ms(), 1)
        .is_err()
    {
        hardening.counters().note_dropped_request();
        let _ = transport::respond(&mut stream, 429, reason(429), None, &[], bounds);
        transport::close(&stream);
        return;
    }

    // Bounded read. `Bounds::observer()` sets `max_body: 0`, so a request that
    // declares ANY body is refused with 413 here — before a body byte is read
    // and without allocating. A health or metrics request has no legitimate
    // body, so there is no size at which this surface can be charged for one.
    let request = match transport::read_request(&mut stream, bounds) {
        Ok(r) => r,
        Err(refusal) => {
            hardening.counters().note_dropped_request();
            transport::respond_refusal(&mut stream, refusal, bounds);
            transport::close(&stream);
            return;
        }
    };

    if started.elapsed() >= bounds.total_deadline {
        transport::respond_refusal(&mut stream, transport::TransportRefusal::Timeout, bounds);
        transport::close(&stream);
        return;
    }

    // `HEAD` returns exactly the headers `GET` would, including the
    // `Content-Length` of the body it is not sending.
    let head_only = request.method == "HEAD";

    // Take the reading, then answer. The lock is released before anything
    // touches the socket — unchanged from the previous implementation, and the
    // reason this surface cannot stall the node.
    let reading = handle.observe();
    let reply = route(&request.method, &request.target, reading.as_ref());
    let _ = transport::respond_framed(
        &mut stream,
        reply.code,
        reason(reply.code),
        Some(reply.content_type),
        reply.body.as_bytes(),
        !head_only,
        bounds,
    );
    transport::close(&stream);
}

#[cfg(test)]
#[path = "observe_tests.rs"]
mod observe_tests;
