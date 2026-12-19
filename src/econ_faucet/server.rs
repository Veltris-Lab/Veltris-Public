//! The faucet's HTTP front door (Phase 126 M3).
//!
//! One write route and three read routes. The read routes are the same shape as
//! the node's operator surface: no wallet, no balance, no control, no shutdown.
//!
//! # Requests are serialized, on purpose
//!
//! Every payout decision takes the faucet mutex for the whole of decide →
//! record → submit. Two concurrent requests therefore cannot both pass a budget
//! check that only one of them fits in, which is the race a faucet must not
//! lose. The lock is **released before the response is written**, so a slow
//! client never holds the next caller's decision hostage — the discipline Phase
//! 123 established for the chain lock, applied to this one.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::net_hardening::SharedHardening;

use super::{Faucet, Outcome};

/// Default request workers. Payouts serialize on the faucet mutex anyway; the
/// workers exist so a slow client cannot stop the read routes being served.
pub const DEFAULT_WORKERS: usize = 2;
/// The largest request body accepted. A funding request is a few dozen bytes.
pub const MAX_BODY_BYTES: usize = 4 * 1024;

/// A faucet shared with its HTTP workers.
pub type SharedFaucet = Arc<Mutex<Faucet>>;

/// Who the faucet is willing to believe about a client's address.
///
/// Taken once at bind and never mutated, like the rest of the configuration —
/// nothing can change who is trusted underneath a request already being
/// decided.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SourcePolicy {
    /// Addresses permitted to speak for a client. **Empty means nobody**, and
    /// empty is the default: the direct peer is then always the client.
    pub trusted_proxies: Vec<IpAddr>,
    /// The header to read, lowercased, once the peer is trusted.
    pub header: Option<&'static str>,
}

impl SourcePolicy {
    /// The policy that trusts nothing — what an unconfigured faucet uses.
    pub fn direct() -> SourcePolicy {
        SourcePolicy::default()
    }

    /// Build from a faucet configuration.
    pub fn from_config(cfg: &super::FaucetConfig) -> SourcePolicy {
        SourcePolicy {
            trusted_proxies: cfg.trusted_proxy_addrs(),
            header: cfg.forwarded_header.header_name(),
        }
    }

    fn trusts(&self, ip: &IpAddr) -> bool {
        self.trusted_proxies.contains(ip)
    }
}

/// Decide which address a request is attributed to.
///
/// **Rightmost-untrusted.** The header is a list appended to by each hop, so
/// the entries a client could have written are on the *left* and the entries
/// the infrastructure wrote are on the *right*. Walking right to left and
/// stopping at the first address that is not itself a trusted proxy therefore
/// yields the address the nearest trusted hop actually observed. Reading the
/// leftmost entry instead — the obvious implementation — lets any client write
/// its own source into the request and choose which cooldown bucket it lands
/// in, which is worse than not reading the header at all.
///
/// Every uncertain case falls back to the direct peer, which is the address
/// that cannot be forged:
///
/// - no policy configured, or the header disabled;
/// - the peer is not a trusted proxy — **a header from an untrusted peer is
///   never read**, whatever it contains;
/// - the header is absent, empty, or unparseable;
/// - every entry is itself a trusted proxy, so no client address is present.
///
/// The chain is examined and discarded. Nothing but the single attributed
/// address is returned, so nothing downstream can store the rest of it.
pub fn attribute_source(peer: IpAddr, header_value: Option<&str>, policy: &SourcePolicy) -> IpAddr {
    if policy.header.is_none() || policy.trusted_proxies.is_empty() {
        return peer;
    }
    if !policy.trusts(&peer) {
        return peer;
    }
    let Some(raw) = header_value else {
        return peer;
    };
    for part in raw.rsplit(',') {
        let Some(ip) = parse_forwarded_addr(part.trim()) else {
            // A malformed entry is skipped rather than trusted or fatal: a hop
            // that writes "unknown" is common, and it is not a reason to
            // discard the entries beside it.
            continue;
        };
        if !policy.trusts(&ip) {
            return ip;
        }
    }
    peer
}

/// Parse one forwarded-list entry into an address.
///
/// Accepts a bare address, an IPv4 address with a port, and an IPv6 address in
/// brackets with or without a port. Anything else is `None`.
fn parse_forwarded_addr(text: &str) -> Option<IpAddr> {
    let text = text.trim().trim_matches('"');
    if text.is_empty() {
        return None;
    }
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Some(rest) = text.strip_prefix('[') {
        let end = rest.find(']')?;
        return rest[..end].parse::<IpAddr>().ok();
    }
    // `1.2.3.4:5678`, but never `::1` — a bare IPv6 address is full of colons
    // and has already been tried above.
    if let Some((host, port)) = text.rsplit_once(':')
        && !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
    {
        return host.parse::<IpAddr>().ok().filter(|ip| ip.is_ipv4());
    }
    None
}

/// What a request should be answered with.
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

fn quote(s: &str) -> String {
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

/// Pull one string field out of a small JSON object without a parser.
///
/// The body is bounded to a few kilobytes and has exactly two fields; a
/// hand-rolled reader is smaller than the alternative and cannot be surprised by
/// a nesting depth it did not expect.
pub fn field(body: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\"");
    let start = body.find(&key)? + key.len();
    let rest = &body[start..];
    let colon = rest.find(':')?;
    let rest = &rest[colon + 1..];
    let open = rest.find('"')?;
    let rest = &rest[open + 1..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                let next = chars.next()?;
                out.push(match next {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    other => other,
                });
            }
            c => out.push(c),
        }
        if out.len() > 512 {
            return None;
        }
    }
    None
}

/// Render an outcome as (status, body).
pub fn render(outcome: &Outcome) -> Reply {
    let (code, body) = match outcome {
        Outcome::Granted { txid, amount } => (
            200,
            format!(
                "{{\"status\":\"granted\",\"txid\":{},\"amount_stardust\":{amount}}}",
                quote(txid)
            ),
        ),
        Outcome::Replayed { txid, disposition } => (
            200,
            format!(
                "{{\"status\":\"replayed\",\"txid\":{},\"disposition\":{}}}",
                match txid {
                    Some(t) => quote(t),
                    None => "null".to_string(),
                },
                quote(disposition.label())
            ),
        ),
        Outcome::DryRun { txid, amount } => (
            200,
            format!(
                "{{\"status\":\"dry-run\",\"txid\":{},\"amount_stardust\":{amount},\
                 \"submitted\":false}}",
                quote(txid)
            ),
        ),
        Outcome::Refused(refusal) => (
            429,
            format!(
                "{{\"status\":\"refused\",\"reason\":{},\"message\":{},\"retry_after_secs\":{}}}",
                quote(refusal.label()),
                quote(&refusal.message()),
                match refusal.retry_after_secs() {
                    Some(s) => s.to_string(),
                    None => "null".to_string(),
                }
            ),
        ),
        Outcome::Unavailable { state, detail } => (
            503,
            format!(
                "{{\"status\":\"unavailable\",\"state\":{},\"detail\":{}}}",
                quote(state),
                quote(detail)
            ),
        ),
        Outcome::BadRequest { detail } => (
            400,
            format!(
                "{{\"status\":\"bad-request\",\"detail\":{}}}",
                quote(detail)
            ),
        ),
    };
    Reply {
        code,
        content_type: JSON,
        body,
    }
}

/// Render a reading as `/status` JSON.
pub fn status_json(o: &super::FaucetObservation) -> String {
    let mut denials = String::new();
    for (i, (k, v)) in o.counters.denials.iter().enumerate() {
        if i > 0 {
            denials.push(',');
        }
        denials.push_str(&format!("{}:{}", quote(k), v));
    }
    let mut recovery = String::new();
    for (i, (k, v)) in o.counters.recovery.iter().enumerate() {
        if i > 0 {
            recovery.push(',');
        }
        recovery.push_str(&format!("{}:{}", quote(k), v));
    }
    format!(
        "{{\"state\":{},\"detail\":{},\"paying\":{},\"dry_run\":{},\"height\":{},\
         \"peers\":{},\"uptime_secs\":{},\"pending\":{},\"window_remaining_stardust\":{},\
         \"lifetime_remaining_stardust\":{},\"requests\":{},\"approvals\":{},\
         \"completed\":{},\"expired\":{},\"rebroadcasts\":{},\"replays\":{},\
         \"denials\":{{{denials}}},\"recovery\":{{{recovery}}}}}",
        quote(o.state),
        quote(&o.detail),
        o.paying,
        o.dry_run,
        o.height,
        o.peers,
        o.uptime_secs,
        o.pending,
        o.window_remaining,
        match o.lifetime_remaining {
            Some(v) => v.to_string(),
            None => "null".to_string(),
        },
        o.counters.requests,
        o.counters.approvals,
        o.counters.completed,
        o.counters.expired,
        o.counters.rebroadcasts,
        o.counters.idempotent_replays,
    )
}

/// Render a reading as Prometheus text.
pub fn metrics_text(o: &super::FaucetObservation) -> String {
    let mut out = String::with_capacity(2048);
    let mut gauge = |name: &str, help: &str, value: u64| {
        out.push_str(&format!(
            "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}\n"
        ));
    };
    gauge(
        "veltris_faucet_up",
        "1 when the faucet is in a state that pays.",
        u64::from(o.paying),
    );
    gauge(
        "veltris_faucet_chain_height",
        "Chain height as the faucet sees it.",
        o.height,
    );
    gauge(
        "veltris_faucet_peers_configured",
        "Peers configured, at least one of which must pull from this faucet.",
        o.peers as u64,
    );
    gauge(
        "veltris_faucet_requests_total",
        "Funding requests seen, including retries and refusals.",
        o.counters.requests,
    );
    gauge(
        "veltris_faucet_approvals_total",
        "Requests that produced a payout.",
        o.counters.approvals,
    );
    gauge(
        "veltris_faucet_completed_total",
        "Payouts observed on the chain.",
        o.counters.completed,
    );
    gauge(
        "veltris_faucet_expired_total",
        "Payouts that never arrived and aged out.",
        o.counters.expired,
    );
    gauge(
        "veltris_faucet_pending",
        "Payouts awaiting confirmation.",
        o.pending as u64,
    );
    gauge(
        "veltris_faucet_rebroadcasts_total",
        "Re-admissions attempted across all restarts.",
        o.counters.rebroadcasts,
    );
    gauge(
        "veltris_faucet_replays_total",
        "Retries answered from the ledger instead of paying again.",
        o.counters.idempotent_replays,
    );
    gauge(
        "veltris_faucet_window_remaining_stardust",
        "Stardust left in the current rolling window.",
        o.window_remaining,
    );
    if let Some(v) = o.lifetime_remaining {
        gauge(
            "veltris_faucet_lifetime_remaining_stardust",
            "Stardust left in the lifetime budget.",
            v,
        );
    }
    // Denials and recovery actions carry a label, so they are written directly
    // rather than through the helper.
    out.push_str(
        "# HELP veltris_faucet_denials_total Refusals by reason.\n\
         # TYPE veltris_faucet_denials_total gauge\n",
    );
    for (reason, count) in &o.counters.denials {
        out.push_str(&format!(
            "veltris_faucet_denials_total{{reason=\"{reason}\"}} {count}\n"
        ));
    }
    out.push_str(
        "# HELP veltris_faucet_recovery_total Startup reconciliation actions by kind.\n\
         # TYPE veltris_faucet_recovery_total gauge\n",
    );
    for (kind, count) in &o.counters.recovery {
        out.push_str(&format!(
            "veltris_faucet_recovery_total{{kind=\"{kind}\"}} {count}\n"
        ));
    }
    out
}

/// Route one request. `now` and `body` are supplied so this is testable without
/// a socket; the faucet is locked only for the duration of the call.
pub fn route(
    faucet: &SharedFaucet,
    now: u64,
    method: &str,
    path: &str,
    source: &str,
    body: &str,
) -> Reply {
    let path = path.split('?').next().unwrap_or(path);
    match (method, path) {
        ("POST", "/request") => {
            let Some(address) = field(body, "address") else {
                return Reply {
                    code: 400,
                    content_type: JSON,
                    body: "{\"status\":\"bad-request\",\"detail\":\"a JSON body with an \
                           \\\"address\\\" field is required\"}"
                        .to_string(),
                };
            };
            // A caller-supplied id makes its own retries idempotent. Without
            // one, the faucet derives a stable id itself — see
            // `Faucet::derive_request_id`, which needs the configured cooldown
            // and so lives with the faucet rather than here.
            let request_id = field(body, "request_id").unwrap_or_default();
            let mut guard = match faucet.lock() {
                Ok(g) => g,
                Err(_) => {
                    return Reply {
                        code: 503,
                        content_type: JSON,
                        body: "{\"status\":\"unavailable\",\"detail\":\"the faucet is \
                               not in a usable state\"}"
                            .to_string(),
                    };
                }
            };
            let outcome = guard.request(now, &request_id, &address, source);
            drop(guard);
            render(&outcome)
        }
        ("GET" | "HEAD", "/health") => match faucet.lock() {
            Ok(g) => {
                let paying = g.readiness().may_pay();
                let label = g.readiness().label();
                drop(g);
                if paying {
                    Reply {
                        code: 200,
                        content_type: JSON,
                        body: format!("{{\"status\":\"ok\",\"state\":{}}}", quote(label)),
                    }
                } else {
                    Reply {
                        code: 503,
                        content_type: JSON,
                        body: format!("{{\"status\":\"unavailable\",\"state\":{}}}", quote(label)),
                    }
                }
            }
            Err(_) => Reply {
                code: 503,
                content_type: JSON,
                body: "{\"status\":\"unavailable\"}".to_string(),
            },
        },
        ("GET" | "HEAD", "/status") => match faucet.lock() {
            Ok(g) => {
                let o = g.observe(now);
                drop(g);
                Reply {
                    code: 200,
                    content_type: JSON,
                    body: status_json(&o),
                }
            }
            Err(_) => Reply {
                code: 503,
                content_type: JSON,
                body: "{\"status\":\"unavailable\"}".to_string(),
            },
        },
        ("GET" | "HEAD", "/metrics") => match faucet.lock() {
            Ok(g) => {
                let o = g.observe(now);
                drop(g);
                Reply {
                    code: 200,
                    content_type: TEXT,
                    body: metrics_text(&o),
                }
            }
            Err(_) => Reply {
                code: 503,
                content_type: JSON,
                body: "{\"status\":\"unavailable\"}".to_string(),
            },
        },
        (m, _) if m != "GET" && m != "HEAD" && m != "POST" => Reply {
            code: 405,
            content_type: JSON,
            body: "{\"error\":\"method not allowed\"}".to_string(),
        },
        _ => Reply {
            code: 404,
            content_type: JSON,
            body: "{\"error\":\"not found\"}".to_string(),
        },
    }
}

/// The faucet's HTTP listener.
/// Fixed reason phrases for the codes this service returns.
///
/// Never sourced from the request: a phrase taken from a client reflects
/// attacker bytes into the response line.
fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

pub struct FaucetServer {
    addr: SocketAddr,
    listener: Arc<std::net::TcpListener>,
    shutdown: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    hardening: SharedHardening,
    live: Arc<std::sync::atomic::AtomicUsize>,
}

impl FaucetServer {
    /// Bind behind a hardening context. There is no unhardened constructor.
    ///
    /// `policy` decides which address each request is attributed to; pass
    /// [`SourcePolicy::direct`] to trust nothing, which is what an
    /// unconfigured faucet does.
    pub fn bind_hardened(
        faucet: Arc<Mutex<Faucet>>,
        addr: &str,
        workers: usize,
        hardening: SharedHardening,
        policy: SourcePolicy,
    ) -> io::Result<FaucetServer> {
        FaucetServer::bind_with_bounds(
            faucet,
            addr,
            workers,
            hardening,
            policy,
            FaucetServer::bounds(),
        )
    }

    /// The transport bounds this service runs with.
    ///
    /// `max_body` is the cap this faucet already enforced, so the body a caller
    /// may send does not change with the transport — what changes is that an
    /// over-cap body is now refused **before it is read** rather than read and
    /// then discarded. The method set is exactly what [`route`] answers:
    /// `POST /request`, and `GET`/`HEAD` on the three read endpoints.
    /// `require_content_length` is false because those three carry no body.
    pub fn bounds() -> crate::econ_rpc::transport::Bounds {
        crate::econ_rpc::transport::Bounds {
            max_body: MAX_BODY_BYTES,
            read_deadline: std::time::Duration::from_secs(10),
            write_deadline: std::time::Duration::from_secs(10),
            total_deadline: std::time::Duration::from_secs(30),
            max_live: 64,
            methods: &["GET", "HEAD", "POST"],
            require_content_length: false,
        }
    }

    /// Bind with explicit bounds, for tests that need a short deadline.
    pub fn bind_with_bounds(
        faucet: Arc<Mutex<Faucet>>,
        addr: &str,
        workers: usize,
        hardening: SharedHardening,
        policy: SourcePolicy,
        bounds: crate::econ_rpc::transport::Bounds,
    ) -> io::Result<FaucetServer> {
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
            let faucet = Arc::clone(&faucet);
            let policy = policy.clone();
            handles.push(std::thread::spawn(move || {
                hardening.counters().worker_started();
                let _ = transport::accept_loop(
                    &listener,
                    &shutdown,
                    bounds.max_live,
                    &live,
                    |stream, peer, permit| {
                        serve_connection(stream, peer, &faucet, &hardening, &policy, bounds);
                        drop(permit);
                    },
                );
                hardening.counters().worker_exited();
            }));
        }
        Ok(FaucetServer {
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

    /// How many connections are being served right now.
    pub fn live_connections(&self) -> usize {
        crate::econ_rpc::transport::Permit::live(&self.live)
    }

    /// Stop admitting and join every worker.
    ///
    /// No `unblock` and no poke. Each worker polls its accept with a short
    /// timeout, so the flag is sufficient. The old shutdown sent one trivial
    /// request per worker because `unblock` alone did not reliably release a
    /// parked one — and a shutdown that depends on a request being served is a
    /// shutdown that cannot be tested.
    pub fn shutdown(self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.hardening.shutdown().request_stop();
        for w in self.workers {
            let _ = w.join();
        }
        drop(self.listener);
    }
}

/// Serve one faucet connection: attribute, admit, read bounded, route, close.
///
/// The attribution and the rate limit are decided **before any body is read**.
/// Under `tiny_http` they could not be: the limiter ran after `recv()`, and a
/// request was fully parsed on a pool thread before `recv()` returned it, so a
/// stalled or oversized body was already paid for by the time the limiter saw
/// the peer — and the 429 path then dropped the `Request` unread, which charged
/// `EqualReader::drop` for the whole declared length on the way out.
fn serve_connection(
    mut stream: std::net::TcpStream,
    peer: SocketAddr,
    faucet: &Arc<Mutex<Faucet>>,
    hardening: &SharedHardening,
    policy: &SourcePolicy,
    bounds: crate::econ_rpc::transport::Bounds,
) {
    use crate::econ_rpc::transport;

    let started = std::time::Instant::now();

    // THE ORDER HERE IS THE POINT, and the first version of this function had it
    // wrong. With the rate limit after the read, a refused caller that declared
    // a large body still cost a full read deadline -- ten seconds of a worker,
    // per connection, for a caller the service had already decided not to serve.
    // A test measured exactly that: "a refused caller cost 10.0171593s".
    //
    // So the head is read first (bounded by MAX_HEAD_BYTES and the deadline),
    // attribution and admission are decided from it, and ONLY THEN is the body
    // read. A refused caller never reaches the body at all.
    let mut attributed = None;
    let gated = transport::read_request_gated(&mut stream, bounds, |_method, _target, headers| {
        // One attribution, used for everything. The rate limiter and the
        // cooldown must agree about who is asking, or one of them is counting a
        // different population from the other and neither number means what it
        // says.
        let header = policy.header.and_then(|name| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        });
        let who = attribute_source(peer.ip(), header, policy);
        attributed = Some(who);
        if hardening.allow_request(who, hardening.now_ms(), 1).is_err() {
            hardening.counters().note_dropped_request();
            return Err(429);
        }
        Ok(())
    });

    let request = match gated {
        Ok(r) => r,
        Err(transport::GatedRefusal::Gate(status)) => {
            let _ = transport::respond(&mut stream, status, reason(status), None, &[], bounds);
            transport::close(&stream);
            return;
        }
        Err(transport::GatedRefusal::Transport(refusal)) => {
            hardening.counters().note_dropped_request();
            transport::respond_refusal(&mut stream, refusal, bounds);
            transport::close(&stream);
            return;
        }
    };

    let source = attributed
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string());

    if started.elapsed() >= bounds.total_deadline {
        transport::respond_refusal(&mut stream, transport::TransportRefusal::Timeout, bounds);
        transport::close(&stream);
        return;
    }

    let head_only = request.method == "HEAD";
    let body = String::from_utf8(request.body.clone()).unwrap_or_default();
    let now = unix_now();
    let reply = route(
        faucet,
        now,
        &request.method,
        &request.target,
        &source,
        &body,
    );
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

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "server_transport_tests.rs"]
mod server_transport_tests;
