//! HTTP helpers shared by every server in the tree.
//!
//! These live here, and not in [`crate::rpc`], so that the shipped
//! `veltris-node` path has no textual dependency on the legacy RPC module.
//! Before Phase 127 M10.3, `econ_rpc` called `crate::rpc::read_body_capped`,
//! which put the whole legacy module — and transitively the legacy chain,
//! mempool, miner and p2p modules — into the economic node's reachable set
//! even though not one of them was ever executed. Moving the two items a
//! neutral module makes that separation structural rather than a matter of
//! reading the call graph carefully.
//!
//! Nothing here holds state or touches a chain: the body reader is a pure
//! function over `dyn Read`.

/// Maximum accepted HTTP request body, in bytes. Larger bodies are dropped (so
/// they fail to parse) rather than buffered unboundedly — a memory-exhaustion
/// guard shared by the RPC, explorer, faucet, and pool servers. 16 MiB
/// comfortably fits the largest legitimate request, a full block submission.
pub const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Read an HTTP request body, never buffering more than [`MAX_HTTP_BODY_BYTES`].
/// A body at or over the cap is discarded (returns empty), so the route rejects
/// it as malformed instead of exhausting memory. Used by every HTTP server.
pub fn read_body_capped(reader: &mut dyn std::io::Read) -> String {
    use std::io::Read;
    let mut buf = Vec::new();
    // Read one byte past the cap so an over-limit body is detectable, then stop.
    let _ = reader
        .take(MAX_HTTP_BODY_BYTES as u64 + 1)
        .read_to_end(&mut buf);
    if buf.len() > MAX_HTTP_BODY_BYTES {
        return String::new(); // over cap: empty body → parse fails → 400
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_body_capped_enforces_limit() {
        let mut small = std::io::Cursor::new(b"{\"to\":\"x\"}".to_vec());
        assert_eq!(read_body_capped(&mut small), "{\"to\":\"x\"}");

        let big = vec![b'a'; MAX_HTTP_BODY_BYTES + 1000];
        let mut cur = std::io::Cursor::new(big);
        assert_eq!(read_body_capped(&mut cur), "");

        let exact = vec![b'b'; MAX_HTTP_BODY_BYTES];
        let mut cur = std::io::Cursor::new(exact);
        assert_eq!(read_body_capped(&mut cur).len(), MAX_HTTP_BODY_BYTES);
    }
}

/// How long one request body may take to arrive, in milliseconds.
///
/// Generous for a legitimate client — a 16 MiB block submission over a slow link
/// finishes well inside it — and fatal to a drip feed.
pub const BODY_READ_DEADLINE_MS: u64 = 10_000;

/// Read an HTTP request body under a byte cap **and** a wall-clock deadline.
///
/// # Why the byte cap was not enough
///
/// [`read_body_capped`] is `take(cap+1).read_to_end(..)`: bounded in bytes,
/// unbounded in time. A client that sends one byte a second holds a worker for
/// as long as it likes, and with a bounded worker pool a handful of such clients
/// is the service. `tiny_http::Server::recv_timeout` does not help — it bounds
/// waiting for the *next* request, not reading one already accepted, and the
/// crate exposes no per-connection timeout.
///
/// # What this bounds, and what it does not
///
/// It bounds the **total time across reads**, which is the drip feed: every
/// `read` call checks the deadline first, so a client that keeps the socket
/// alive by sending a byte at a time is cut off.
///
/// It does **not** bound a single `read` that blocks for ever — headers, then
/// silence, on a connection the peer never closes. Interrupting that needs a
/// `set_read_timeout` on the socket, and the socket belongs to `tiny_http`,
/// which neither exposes it nor sets one. **That half is open**, and it is one
/// of the two reasons the oracle's `bounded_http` replaces the reading path
/// rather than wrapping it. Recorded here rather than left implicit, so the
/// remaining gap is visible at the place it exists.
///
/// On deadline, the body read so far is discarded and an empty string returned —
/// the same signal as an over-cap body, so the route answers `-32700` instead of
/// inventing a new outcome.
pub fn read_body_capped_by(reader: &mut dyn std::io::Read, deadline_ms: u64) -> String {
    use std::io::Read;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(deadline_ms);
    let mut guarded = DeadlineReader {
        inner: reader,
        deadline,
        expired: false,
    };
    let mut buf = Vec::new();
    let _ = (&mut guarded)
        .take(MAX_HTTP_BODY_BYTES as u64 + 1)
        .read_to_end(&mut buf);
    if guarded.expired || buf.len() > MAX_HTTP_BODY_BYTES {
        return String::new();
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// A reader that stops once a deadline has passed.
struct DeadlineReader<'a> {
    inner: &'a mut dyn std::io::Read,
    deadline: std::time::Instant,
    /// Set when the deadline stopped the read, so the caller can tell a timeout
    /// from a body that genuinely ended. Without it a drip feed looks like a
    /// short body and would be dispatched.
    expired: bool,
}

impl std::io::Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if std::time::Instant::now() >= self.deadline {
            self.expired = true;
            // Ok(0) rather than an error: `read_to_end` stops on either, and a
            // clean stop keeps the caller's control flow the same as a body that
            // simply ended. `expired` is what distinguishes them.
            return Ok(0);
        }
        self.inner.read(buf)
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use std::io::Read;

    /// A reader that yields one byte per call after sleeping — a drip feed.
    struct Drip {
        remaining: usize,
        per_read: std::time::Duration,
        reads: usize,
    }

    impl Read for Drip {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.remaining == 0 || buf.is_empty() {
                return Ok(0);
            }
            std::thread::sleep(self.per_read);
            self.reads += 1;
            self.remaining -= 1;
            buf[0] = b'x';
            Ok(1)
        }
    }

    #[test]
    fn a_drip_feed_is_cut_off_at_the_deadline_rather_than_held() {
        let mut d = Drip {
            remaining: 10_000,
            per_read: std::time::Duration::from_millis(2),
            reads: 0,
        };
        let started = std::time::Instant::now();
        let body = read_body_capped_by(&mut d, 60);
        let took = started.elapsed();
        // Empty: a timed-out body must not be dispatched as a short one.
        assert!(body.is_empty(), "a drip feed produced a dispatchable body");
        // It stopped early rather than reading all 10,000 bytes.
        assert!(
            d.reads < 10_000,
            "the reader drained the whole drip: {} reads",
            d.reads
        );
        // 10,000 reads at 2 ms each would be 20 seconds; the deadline was 60 ms.
        assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
    }

    #[test]
    fn a_body_that_arrives_in_time_is_returned_whole() {
        // The positive control: without it this would pass on a reader that
        // always returns empty.
        let mut src = std::io::Cursor::new(b"{\"jsonrpc\":\"2.0\"}".to_vec());
        let body = read_body_capped_by(&mut src, 10_000);
        assert_eq!(body, "{\"jsonrpc\":\"2.0\"}");
    }

    #[test]
    fn the_byte_cap_still_applies_under_a_generous_deadline() {
        let big = vec![b'x'; MAX_HTTP_BODY_BYTES + 1];
        let mut src = std::io::Cursor::new(big);
        assert!(read_body_capped_by(&mut src, 60_000).is_empty());
    }

    #[test]
    fn a_body_exactly_at_the_cap_is_accepted() {
        let at = vec![b'x'; MAX_HTTP_BODY_BYTES];
        let mut src = std::io::Cursor::new(at);
        assert_eq!(
            read_body_capped_by(&mut src, 60_000).len(),
            MAX_HTTP_BODY_BYTES
        );
    }

    #[test]
    fn an_already_expired_deadline_reads_nothing_at_all() {
        let mut d = Drip {
            remaining: 100,
            per_read: std::time::Duration::from_millis(0),
            reads: 0,
        };
        let body = read_body_capped_by(&mut d, 0);
        assert!(body.is_empty());
        assert_eq!(
            d.reads, 0,
            "a read happened after the deadline had already passed"
        );
    }

    #[test]
    fn control_the_undeadlined_reader_would_drain_the_same_drip() {
        // Proves the test above measures the deadline and not the Drip's own
        // limit: the original reader consumes every byte.
        let mut d = Drip {
            remaining: 50,
            per_read: std::time::Duration::from_millis(0),
            reads: 0,
        };
        let body = read_body_capped(&mut d);
        assert_eq!(body.len(), 50);
        assert_eq!(d.reads, 50);
    }
}
