//! A bounded reading path for the economic JSON-RPC service, replacing
//! `tiny_http`'s.
//!
//! # Why a replacement rather than a check
//!
//! Two defects in `tiny_http` 0.12.0 cannot be fixed from outside it, and both
//! were confirmed in the vendored crate rather than taken on report:
//!
//! 1. **An allocation sized by the client's own number, in `Drop`.**
//!    `util/equal_reader.rs:70` does `vec![0; remaining_to_read]`, and
//!    `remaining_to_read` starts at the declared `Content-Length` and is
//!    decremented only by bytes actually read (`:54`). `request.rs:191-215`
//!    takes that length unbounded. So a request declaring 1.5 GB and sending no
//!    body charges over 1.4 GiB when the connection is cleaned up — and the
//!    16 MiB body cap sits on the **wrong side** of it. The rate-limit path
//!    (HTTP 429) responds *without reading the body*, which leaves the entire
//!    declared length to allocate, so the hardening made the charge **cheaper**
//!    to trigger rather than dearer. It cannot be closed by adding a check:
//!    avoiding the allocation requires `size` to reach zero, which means reading
//!    the whole declared body — the denial of service itself.
//! 2. **No read deadline on an accepted request.** `recv_timeout` bounds waiting
//!    for the *next* request; the crate exposes no per-connection timeout. A
//!    client that sends headers then falls silent holds a worker until the OS
//!    gives up.
//!
//! Both have one cause: **`tiny_http` owns the socket.** This module owns it
//! instead, which is the only reason the fixes are possible at all.
//!
//! # What this is, and what it refuses to be
//!
//! A reader for exactly one request shape:
//!
//! ```text
//! POST <target> HTTP/1.1
//! Content-Length: <n <= cap>
//! <other headers, bounded in count and in total size>
//!
//! <exactly n bytes>
//! ```
//!
//! It is deliberately **not** an HTTP implementation. No chunked transfer
//! encoding, no keep-alive, no pipelining, no header continuation, no
//! `Expect: 100-continue`, no upgrade, no compression, no trailers. Each is
//! refused rather than handled, because every feature is a parser and every
//! parser is somewhere to be wrong. A general HTTP server is a much larger thing
//! to get right, which is the argument for a vetted crate — and the argument for
//! keeping this as small as it is until there is one. The local registry holds
//! no other HTTP crate: no hyper, no axum, not even httparse.
//!
//! # What it guarantees, and by what mechanism
//!
//! * **Bounded head** — at most [`MAX_HEAD_BYTES`] before the blank line and at
//!   most [`MAX_HEADERS`] header lines, then the connection is closed.
//! * **Bounded body** — `Content-Length` is required, parsed strictly, and
//!   refused above the cap *before one body byte is read*.
//! * **No allocation sized by a declared length.** See [`read_body`]: the buffer
//!   grows with bytes that have **actually arrived**, so declaring 16 MiB and
//!   sending nothing costs nothing. This is a deliberate divergence from the
//!   original, which reserved the declared length up front — bounded, and still
//!   more than a liar should get.
//! * **No cleanup read at all.** On any refusal the socket is shut down and
//!   dropped. Nothing downstream can size an allocation from an attacker's
//!   number, because there is no downstream: this module owns the socket.
//! * **Absolute deadlines** — one deadline for the whole request, armed with
//!   `set_read_timeout` recomputed before **every** read, so a client dripping
//!   one byte per timeout period cannot extend its life a byte at a time. This
//!   is what bounds a single blocking read.
//! * **Bounded occupancy** — a counting [`Permit`] released by `Drop`, so a
//!   connection over the limit is closed at once rather than queued. Queueing is
//!   how a bound becomes a delay.
//! * **Deterministic shutdown** — a stop flag checked between accepts on a
//!   non-blocking listener, so no worker has to be woken with a fake request.
//!
//! # What it does NOT do
//!
//! It makes no authorization decision. The method-class policy
//! ([`super::policy`]) and the Phase-119 rate limiter run above it, unchanged,
//! and the body goes to the existing `handle_body`. This file is the transport
//! boundary and nothing else, which is the only reason it is small enough to
//! read in one sitting.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Largest request head accepted, including the terminating blank line.
///
/// 16 KiB is far more than a JSON-RPC POST needs — a handful of headers — and
/// far less than a buffer worth attacking.
pub const MAX_HEAD_BYTES: usize = 16 * 1024;

/// Largest number of header lines accepted.
pub const MAX_HEADERS: usize = 64;

/// Body read chunk. Fixed, so no allocation in this file is sized by anything a
/// client sends.
const CHUNK: usize = 16 * 1024;

/// How much body buffer to reserve before any body byte has arrived.
///
/// Deliberately small and unrelated to the declared length. The buffer grows
/// from here as real bytes land.
const INITIAL_BODY_RESERVE: usize = 8 * 1024;

/// How long a worker waits between accept polls when no connection is waiting.
const ACCEPT_POLL_MS: u64 = 20;

/// Why a request was refused at the transport boundary.
///
/// No variant echoes any part of the request back. A transport-level refusal is
/// not the place to start reflecting attacker bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportRefusal {
    /// The head exceeded [`MAX_HEAD_BYTES`] without a blank line.
    HeadTooLarge,
    /// More than [`MAX_HEADERS`] header lines.
    TooManyHeaders,
    /// The request line was not `POST <target> HTTP/1.1`.
    MalformedRequestLine,
    /// A header line had no colon, folded, or had space before the colon.
    MalformedHeader,
    /// The method was not POST.
    MethodNotAllowed,
    /// No `Content-Length`, or one that is not a plain decimal number.
    BadContentLength,
    /// `Content-Length` above the cap.
    BodyTooLarge,
    /// A transfer encoding was offered. Not supported, and not ignored.
    TransferEncodingNotSupported,
    /// Two `Content-Length` headers: a request-smuggling shape.
    DuplicateContentLength,
    /// The deadline passed.
    Timeout,
    /// The peer closed, or the socket failed.
    Disconnected,
}

impl TransportRefusal {
    /// The HTTP status to answer with, where answering is possible at all.
    pub fn status(self) -> u16 {
        match self {
            TransportRefusal::HeadTooLarge | TransportRefusal::TooManyHeaders => 431,
            TransportRefusal::MalformedRequestLine
            | TransportRefusal::MalformedHeader
            | TransportRefusal::BadContentLength
            | TransportRefusal::DuplicateContentLength => 400,
            TransportRefusal::MethodNotAllowed => 405,
            TransportRefusal::BodyTooLarge => 413,
            TransportRefusal::TransferEncodingNotSupported => 501,
            TransportRefusal::Timeout => 408,
            // Nothing to answer: there is no peer left.
            TransportRefusal::Disconnected => 0,
        }
    }

    /// A short, fixed reason phrase. Never includes anything the client sent.
    pub fn tag(self) -> &'static str {
        match self {
            TransportRefusal::HeadTooLarge => "head-too-large",
            TransportRefusal::TooManyHeaders => "too-many-headers",
            TransportRefusal::MalformedRequestLine => "malformed-request-line",
            TransportRefusal::MalformedHeader => "malformed-header",
            TransportRefusal::MethodNotAllowed => "method-not-allowed",
            TransportRefusal::BadContentLength => "bad-content-length",
            TransportRefusal::BodyTooLarge => "body-too-large",
            TransportRefusal::TransferEncodingNotSupported => "transfer-encoding-not-supported",
            TransportRefusal::DuplicateContentLength => "duplicate-content-length",
            TransportRefusal::Timeout => "timeout",
            TransportRefusal::Disconnected => "disconnected",
        }
    }
}

/// One accepted request, already bounded in every dimension.
pub struct BoundedRequest {
    /// The method, which is always one of [`Bounds::methods`].
    ///
    /// Carried because this transport now serves two services with different
    /// verb sets, and because `HEAD` must be distinguished from `GET` at the
    /// response boundary rather than guessed at.
    pub method: String,
    /// The request target, as sent. Bounded by [`MAX_HEAD_BYTES`].
    pub target: String,
    /// Header name/value pairs, names lower-cased. Bounded in count and size.
    pub headers: Vec<(String, String)>,
    /// The body: exactly `Content-Length` bytes.
    pub body: Vec<u8>,
}

impl BoundedRequest {
    /// The first value for `name`, which must already be lower-case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Limits for one served request.
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    /// Largest accepted body.
    pub max_body: usize,
    /// Absolute budget for reading the whole request.
    pub read_deadline: Duration,
    /// Absolute budget for writing the response.
    pub write_deadline: Duration,
    /// Absolute budget for the whole request, reading and dispatch together.
    pub total_deadline: Duration,
    /// Most connections served at once, across all workers.
    pub max_live: usize,
    /// The HTTP methods this service answers. Everything else gets 405.
    ///
    /// A set rather than a constant because two services share this transport
    /// and speak different halves of HTTP: the JSON-RPC service is POST-only,
    /// the observer is GET/HEAD-only. Neither should accept the other's verbs.
    pub methods: &'static [&'static str],
    /// Whether a request must carry `Content-Length`.
    ///
    /// True for a service whose requests always have a body. **False does not
    /// mean "any length is accepted"** — an absent header means a zero-length
    /// body, and a present one is still parsed strictly and still checked
    /// against [`max_body`](Self::max_body).
    pub require_content_length: bool,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds {
            // Matches the cap this service already enforced, so the body size a
            // caller may send does not change with this transport.
            max_body: crate::http_util::MAX_HTTP_BODY_BYTES,
            read_deadline: Duration::from_secs(10),
            write_deadline: Duration::from_secs(10),
            total_deadline: Duration::from_secs(30),
            max_live: 64,
            methods: &["POST"],
            require_content_length: true,
        }
    }
}

impl Bounds {
    /// Bounds for a read-only observer surface: `GET`/`HEAD` and **no body at
    /// all**.
    ///
    /// `max_body: 0` is the point of this profile, not an oversight. A metrics
    /// or health request has no legitimate body, so any declared length — one
    /// byte or one and a half gigabytes — is refused with 413 **before a body
    /// byte is read and without allocating anything**. That closes the defect
    /// at its source rather than capping it: there is no size at which the
    /// observer reads a body, so there is no size at which it can be charged for
    /// one.
    ///
    /// The deadlines are shorter than the JSON-RPC profile's because a scrape is
    /// a small, local, fast thing. A monitoring client that cannot send a
    /// request line in three seconds is not a monitoring client.
    pub fn observer() -> Bounds {
        Bounds {
            max_body: 0,
            read_deadline: Duration::from_secs(3),
            write_deadline: Duration::from_secs(5),
            total_deadline: Duration::from_secs(10),
            max_live: 32,
            methods: &["GET", "HEAD"],
            require_content_length: false,
        }
    }
}

/// Set the read timeout to what is LEFT of `deadline`.
///
/// Recomputed before every read, which is what makes the deadline absolute. A
/// client sending one byte per timeout period would otherwise live for ever,
/// because each individual read succeeded in time.
fn arm_read(stream: &TcpStream, deadline: Instant) -> Result<(), TransportRefusal> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(TransportRefusal::Timeout);
    }
    stream
        .set_read_timeout(Some(left))
        .map_err(|_| TransportRefusal::Disconnected)
}

fn arm_write(stream: &TcpStream, deadline: Instant) -> Result<(), TransportRefusal> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(TransportRefusal::Timeout);
    }
    stream
        .set_write_timeout(Some(left))
        .map_err(|_| TransportRefusal::Disconnected)
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn write_fault(e: &std::io::Error) -> TransportRefusal {
    if is_timeout(e) {
        TransportRefusal::Timeout
    } else {
        TransportRefusal::Disconnected
    }
}

/// Offset of the CRLFCRLF that ends a head, if it is present.
fn find_head_end(buf: &[u8]) -> Option<usize> {
    if buf.len() < 4 {
        return None;
    }
    (0..=buf.len() - 4).find(|&i| &buf[i..i + 4] == b"\r\n\r\n")
}

/// Read the head up to the blank line, with a hard cap.
///
/// Returns the head without the terminating CRLFCRLF, and anything read past it
/// — because a single read can straddle the boundary and discarding the overrun
/// would corrupt the body.
fn read_head(
    stream: &mut TcpStream,
    deadline: Instant,
) -> Result<(Vec<u8>, Vec<u8>), TransportRefusal> {
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(at) = find_head_end(&buf) {
            let rest = buf.split_off(at + 4);
            buf.truncate(at);
            return Ok((buf, rest));
        }
        if buf.len() >= MAX_HEAD_BYTES {
            return Err(TransportRefusal::HeadTooLarge);
        }
        arm_read(stream, deadline)?;
        match stream.read(&mut chunk) {
            Ok(0) => return Err(TransportRefusal::Disconnected),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(ref e) if is_timeout(e) => return Err(TransportRefusal::Timeout),
            Err(_) => return Err(TransportRefusal::Disconnected),
        }
    }
}

/// Parse a head into a target and headers, strictly.
fn parse_head(
    head: &[u8],
    methods: &[&str],
) -> Result<(String, String, Vec<(String, String)>), TransportRefusal> {
    // A head must be ASCII. Anything else is refused rather than lossily
    // converted: a lossy conversion is somewhere two readers can disagree about
    // what a request said.
    if !head.is_ascii() {
        return Err(TransportRefusal::MalformedHeader);
    }
    let text = std::str::from_utf8(head).map_err(|_| TransportRefusal::MalformedHeader)?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or(TransportRefusal::MalformedRequestLine)?;

    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if parts.next().is_some() || method.is_empty() || target.is_empty() {
        return Err(TransportRefusal::MalformedRequestLine);
    }
    // HTTP/1.1 only. 1.0 has different connection semantics and 0.9 has no
    // headers; neither is approximated.
    if version != "HTTP/1.1" {
        return Err(TransportRefusal::MalformedRequestLine);
    }
    if !methods.contains(&method) {
        return Err(TransportRefusal::MethodNotAllowed);
    }

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(TransportRefusal::TooManyHeaders);
        }
        // A leading space or tab is a continuation line (obs-fold). Refused: it
        // is deprecated, it is a smuggling primitive, and nothing that speaks to
        // this service produces one.
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(TransportRefusal::MalformedHeader);
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(TransportRefusal::MalformedHeader)?;
        // No whitespace between the name and the colon, for the same reason.
        if name.is_empty() || name.ends_with(' ') || name.ends_with('\t') {
            return Err(TransportRefusal::MalformedHeader);
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
    }
    Ok((method.to_string(), target.to_string(), headers))
}

/// The declared body length, strictly, with smuggling shapes refused.
pub fn content_length(
    headers: &[(String, String)],
    cap: usize,
    required: bool,
) -> Result<usize, TransportRefusal> {
    // A transfer encoding beside a content length is the classic smuggling pair.
    // Neither is supported, so ANY transfer encoding is refused outright —
    // `identity` included, because accepting one spelling and not another is how
    // two ends come to disagree about where a body ends.
    if headers.iter().any(|(n, _)| n == "transfer-encoding") {
        return Err(TransportRefusal::TransferEncodingNotSupported);
    }
    let mut found: Option<&str> = None;
    for (n, v) in headers {
        if n != "content-length" {
            continue;
        }
        if found.is_some() {
            return Err(TransportRefusal::DuplicateContentLength);
        }
        found = Some(v.as_str());
    }
    let raw = match found {
        Some(v) => v,
        // No header. For a service whose requests always carry a body that is a
        // malformed request; for one whose requests never do, it is the normal
        // case and means zero bytes. It is NOT "accept any length": a header
        // that IS present still goes through the strict parse and the cap below.
        None if !required => return Ok(0),
        None => return Err(TransportRefusal::BadContentLength),
    };
    // Strictly decimal: no sign, no whitespace, no `+`, no hex, not empty.
    // `str::parse` accepts a leading `+`, which two parsers can read differently.
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TransportRefusal::BadContentLength);
    }
    let n: usize = raw
        .parse()
        .map_err(|_| TransportRefusal::BadContentLength)?;
    if n > cap {
        return Err(TransportRefusal::BodyTooLarge);
    }
    Ok(n)
}

/// Read exactly `want` bytes, in fixed-size chunks, against the deadline.
///
/// **No allocation here is sized by the declared length.** The buffer starts at
/// [`INITIAL_BODY_RESERVE`] and grows with bytes that have actually arrived, and
/// the read chunk is a fixed stack array. A client that declares the cap and
/// sends nothing therefore costs nothing — which is the defect this replaces,
/// and a deliberate improvement on the original, which reserved `want` up front.
fn read_body(
    stream: &mut TcpStream,
    already: Vec<u8>,
    want: usize,
    deadline: Instant,
) -> Result<Vec<u8>, TransportRefusal> {
    let mut body = already;
    if body.len() > want {
        // More bytes arrived than were declared. Refused rather than truncated:
        // the surplus is either the next request in a pipeline or a smuggling
        // attempt, and this transport serves neither.
        return Err(TransportRefusal::BadContentLength);
    }
    body.reserve(want.min(INITIAL_BODY_RESERVE).saturating_sub(body.len()));
    let mut chunk = [0u8; CHUNK];
    while body.len() < want {
        arm_read(stream, deadline)?;
        let room = (want - body.len()).min(CHUNK);
        match stream.read(&mut chunk[..room]) {
            Ok(0) => return Err(TransportRefusal::Disconnected),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(ref e) if is_timeout(e) => return Err(TransportRefusal::Timeout),
            Err(_) => return Err(TransportRefusal::Disconnected),
        }
    }
    Ok(body)
}

/// Read one bounded request from `stream`.
/// Read one request, letting a caller **refuse after the head and before the
/// body is read**.
///
/// The gate exists because of a measured defect in this transport's first
/// faucet wiring: with the rate limiter after `read_request`, a refused caller
/// that declared a large body still cost a full read deadline — ten seconds of
/// a worker, per connection, for a caller the service had already decided not to
/// serve. Reading first and asking afterwards gives an attacker the body read
/// for free.
///
/// The gate sees the method, the target and the headers — everything an
/// attribution or authorization decision needs — and returns `Err(status)` to
/// refuse. On refusal **no body byte is read**, so the declared length costs
/// nothing.
///
/// A service whose profile sets `max_body: 0`, such as the observer, does not
/// need this: it never reads a body in the first place.
pub fn read_request_gated<G>(
    stream: &mut TcpStream,
    bounds: Bounds,
    gate: G,
) -> Result<BoundedRequest, GatedRefusal>
where
    G: FnOnce(&str, &str, &[(String, String)]) -> Result<(), u16>,
{
    let deadline = Instant::now() + bounds.read_deadline;
    let (head, rest) = read_head(stream, deadline).map_err(GatedRefusal::Transport)?;
    let (method, target, headers) =
        parse_head(&head, bounds.methods).map_err(GatedRefusal::Transport)?;

    // The decision point. Everything above is bounded by MAX_HEAD_BYTES and the
    // read deadline, so reaching here is already cheap; everything below is
    // bounded by the body cap but is not FREE, which is why the gate is here and
    // not after.
    if let Err(status) = gate(&method, &target, &headers) {
        return Err(GatedRefusal::Gate(status));
    }

    let want = content_length(&headers, bounds.max_body, bounds.require_content_length)
        .map_err(GatedRefusal::Transport)?;
    let body = read_body(stream, rest, want, deadline).map_err(GatedRefusal::Transport)?;
    Ok(BoundedRequest {
        method,
        target,
        headers,
        body,
    })
}

/// Why a gated read did not produce a request.
#[derive(Debug)]
pub enum GatedRefusal {
    /// The transport refused it; answer with [`respond_refusal`].
    Transport(TransportRefusal),
    /// The caller's gate refused it, with the status to send.
    Gate(u16),
}

pub fn read_request(
    stream: &mut TcpStream,
    bounds: Bounds,
) -> Result<BoundedRequest, TransportRefusal> {
    let deadline = Instant::now() + bounds.read_deadline;
    let (head, rest) = read_head(stream, deadline)?;
    let (method, target, headers) = parse_head(&head, bounds.methods)?;
    let want = content_length(&headers, bounds.max_body, bounds.require_content_length)?;
    let body = read_body(stream, rest, want, deadline)?;
    Ok(BoundedRequest {
        method,
        target,
        headers,
        body,
    })
}

/// Write one response and close.
///
/// `Connection: close` always: this transport serves one request per connection,
/// so there is no keep-alive state to get wrong and no pipeline to mis-frame.
pub fn respond(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: Option<&str>,
    body: &[u8],
    bounds: Bounds,
) -> Result<(), TransportRefusal> {
    respond_framed(stream, status, reason, content_type, body, true, bounds)
}

/// Write one response, optionally **announcing** the body without sending it.
///
/// `send_body: false` writes the `Content-Length` a `GET` would have produced but
/// no body bytes — which is what `HEAD` means, and what the transport this
/// replaces did for itself (`tiny_http/src/request.rs:449` sets
/// `do_not_send_body = self.method == Method::Head`, and `response.rs:431` honours
/// it). A replacement that simply sent the body would change `HEAD` from a
/// protocol-correct answer into a wasteful one; a replacement that sent
/// `Content-Length: 0` would lie about the resource's size, which is the one
/// thing a `HEAD` client asked for.
pub fn respond_framed(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: Option<&str>,
    body: &[u8],
    send_body: bool,
    bounds: Bounds,
) -> Result<(), TransportRefusal> {
    let deadline = Instant::now() + bounds.write_deadline;
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(ct) = content_type {
        head.push_str("Content-Type: ");
        head.push_str(ct);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    arm_write(stream, deadline)?;
    stream
        .write_all(head.as_bytes())
        .map_err(|e| write_fault(&e))?;
    if send_body && !body.is_empty() {
        arm_write(stream, deadline)?;
        stream.write_all(body).map_err(|e| write_fault(&e))?;
    }
    let _ = stream.flush();
    Ok(())
}

/// Answer a transport refusal, where there is still a peer to answer.
pub fn respond_refusal(stream: &mut TcpStream, refusal: TransportRefusal, bounds: Bounds) {
    let status = refusal.status();
    if status == 0 {
        // Disconnected: no peer, nothing to say.
        return;
    }
    let _ = respond(stream, status, refusal.tag(), None, &[], bounds);
}

/// A permit bounding how many connections are being served at once.
///
/// The count is decremented by `Drop`, so a handler that returns early or panics
/// still gives its permit back. A counter decremented at the end of a function
/// is a counter that leaks on the first `?`.
pub struct Permit {
    live: Arc<AtomicUsize>,
}

impl Permit {
    /// Take a permit, or `None` when `max` are already out.
    pub fn take(live: &Arc<AtomicUsize>, max: usize) -> Option<Permit> {
        loop {
            let now = live.load(Ordering::Acquire);
            if now >= max {
                return None;
            }
            if live
                .compare_exchange(now, now + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(Permit {
                    live: Arc::clone(live),
                });
            }
        }
    }

    /// How many are out right now.
    pub fn live(live: &Arc<AtomicUsize>) -> usize {
        live.load(Ordering::Acquire)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Close a stream deliberately, ignoring errors from a peer that already left.
pub fn close(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Both);
}

/// Accept connections until `stop` is set, calling `serve` for each.
///
/// The listener polls rather than blocking, so a stop is noticed between accepts
/// without a connection having to arrive. That is what removes the need to wake a
/// parked worker with a fake request, which the previous transport required and
/// which made shutdown impossible to verify.
pub fn accept_loop(
    listener: &TcpListener,
    stop: &Arc<AtomicBool>,
    max_live: usize,
    live: &Arc<AtomicUsize>,
    mut serve: impl FnMut(TcpStream, SocketAddr, Permit),
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                stream.set_nonblocking(false)?;
                match Permit::take(live, max_live) {
                    Some(permit) => serve(stream, peer, permit),
                    None => {
                        // Over the limit: closed at once rather than queued.
                        close(&stream);
                    }
                }
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(ACCEPT_POLL_MS));
            }
            Err(ref e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod transport_tests;
