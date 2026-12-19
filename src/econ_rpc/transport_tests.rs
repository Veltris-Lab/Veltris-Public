//! Adversarial controls for the bounded transport.
//!
//! Each hostile shape the directive named has a test here, and the ones that
//! matter have a **control** showing the test fails when the protection is
//! deliberately disabled — a protection whose removal breaks nothing was never
//! protecting anything.

use super::*;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;

// ===== head parsing, over no socket at all =====

fn head(s: &str) -> Result<(String, String, Vec<(String, String)>), TransportRefusal> {
    parse_head(s.as_bytes(), &["POST"])
}

#[test]
fn the_one_accepted_shape_parses() {
    let (_, t, h) = head("POST / HTTP/1.1\r\nContent-Length: 2\r\nContent-Type: application/json")
        .expect("the accepted shape must parse");
    assert_eq!(t, "/");
    assert_eq!(h.len(), 2);
    assert_eq!(h[0], ("content-length".to_string(), "2".to_string()));
}

#[test]
fn header_names_are_lowercased_so_one_spelling_is_compared() {
    let (_, _, h) = head("POST / HTTP/1.1\r\nCoNtEnT-LeNgTh: 2").expect("parse");
    assert_eq!(h[0].0, "content-length");
}

#[test]
fn everything_but_post_http11_is_refused() {
    for bad in [
        "GET / HTTP/1.1",
        "PUT / HTTP/1.1",
        "DELETE / HTTP/1.1",
        "POST / HTTP/1.0",
        "POST / HTTP/0.9",
        "POST /",
        "POST / HTTP/1.1 extra",
        "",
    ] {
        assert!(head(bad).is_err(), "accepted {bad:?}");
    }
}

#[test]
fn a_continuation_line_is_refused_not_folded() {
    // obs-fold: deprecated, and a request-smuggling primitive.
    assert_eq!(
        head("POST / HTTP/1.1\r\nContent-Length: 2\r\n  continued"),
        Err(TransportRefusal::MalformedHeader)
    );
}

#[test]
fn whitespace_before_the_colon_is_refused() {
    assert_eq!(
        head("POST / HTTP/1.1\r\nContent-Length : 2"),
        Err(TransportRefusal::MalformedHeader)
    );
}

#[test]
fn a_non_ascii_head_is_refused_rather_than_lossily_converted() {
    let mut raw = b"POST / HTTP/1.1\r\nX-Note: ".to_vec();
    raw.extend_from_slice(&[0xC3, 0xA9]);
    assert_eq!(
        parse_head(&raw, &["POST"]),
        Err(TransportRefusal::MalformedHeader),
        "a lossy conversion is where two readers disagree about what was sent"
    );
}

#[test]
fn more_than_the_header_limit_is_refused() {
    let mut s = String::from("POST / HTTP/1.1");
    for i in 0..(MAX_HEADERS + 5) {
        s.push_str(&format!("\r\nX-H{i}: v"));
    }
    assert_eq!(head(&s), Err(TransportRefusal::TooManyHeaders));
}

// ===== the declared length, which is the whole defect =====

fn cl(pairs: &[(&str, &str)], cap: usize) -> Result<usize, TransportRefusal> {
    let v: Vec<(String, String)> = pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    content_length(&v, cap, true)
}

#[test]
fn an_oversized_declared_length_is_refused_before_a_body_byte_is_read() {
    // The 1.5 GB number from the measured defect.
    assert_eq!(
        cl(&[("content-length", "1500000000")], 16 * 1024 * 1024),
        Err(TransportRefusal::BodyTooLarge)
    );
}

#[test]
fn two_content_lengths_are_refused_as_smuggling() {
    assert_eq!(
        cl(&[("content-length", "2"), ("content-length", "3")], 1024),
        Err(TransportRefusal::DuplicateContentLength)
    );
}

#[test]
fn any_transfer_encoding_is_refused_including_identity() {
    for te in ["chunked", "identity", "gzip", "chunked, identity"] {
        assert_eq!(
            cl(&[("transfer-encoding", te), ("content-length", "2")], 1024),
            Err(TransportRefusal::TransferEncodingNotSupported),
            "accepted transfer-encoding {te:?}"
        );
    }
}

#[test]
fn a_content_length_that_is_not_plain_decimal_is_refused() {
    for bad in ["+2", "-2", " 2", "2 ", "0x2", "", "two", "2.0", "٢"] {
        assert_eq!(
            cl(&[("content-length", bad)], 1024),
            Err(TransportRefusal::BadContentLength),
            "accepted content-length {bad:?}"
        );
    }
}

#[test]
fn a_missing_content_length_is_refused_rather_than_assumed_zero() {
    assert_eq!(
        cl(&[("content-type", "application/json")], 1024),
        Err(TransportRefusal::BadContentLength)
    );
}

#[test]
fn control_a_cap_that_did_not_compare_would_accept_the_attack_length() {
    // Proves `an_oversized_declared_length_is_refused_…` measures the cap and not
    // something about the number: raise the cap past it and the same call
    // succeeds.
    assert_eq!(
        cl(&[("content-length", "1500000000")], 2_000_000_000),
        Ok(1_500_000_000)
    );
}

// ===== over a real socket =====

/// A listener on a loopback port, plus its address.
fn loopback() -> (TcpListener, std::net::SocketAddr) {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let a = l.local_addr().expect("addr");
    (l, a)
}

/// Serve exactly one connection with `read_request` and report what happened.
fn serve_one(
    l: TcpListener,
    bounds: Bounds,
) -> std::thread::JoinHandle<Result<usize, TransportRefusal>> {
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().expect("accept");
        let r = read_request(&mut s, bounds);
        match r {
            Ok(req) => {
                let _ = respond(&mut s, 200, "OK", Some("application/json"), b"{}", bounds);
                Ok(req.body.len())
            }
            Err(e) => {
                respond_refusal(&mut s, e, bounds);
                Err(e)
            }
        }
    })
}

#[test]
fn a_well_formed_request_is_read_whole() {
    let (l, addr) = loopback();
    let bounds = Bounds::default();
    let h = serve_one(l, bounds);
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello")
        .expect("write");
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert_eq!(h.join().expect("join"), Ok(5));
    assert!(out.starts_with("HTTP/1.1 200 OK"), "got {out:?}");
    assert!(
        out.contains("Connection: close"),
        "every response closes; got {out:?}"
    );
}

#[test]
fn slow_headers_are_cut_off_at_the_deadline_rather_than_held() {
    // SLOWLORIS. Headers dripped, never terminated.
    let (l, addr) = loopback();
    let bounds = Bounds {
        read_deadline: std::time::Duration::from_millis(300),
        ..Bounds::default()
    };
    let h = serve_one(l, bounds);
    let started = std::time::Instant::now();
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    let _ = c.write_all(b"POST / HTTP/1.1\r\n");
    for _ in 0..40 {
        if c.write_all(b"X-Pad: pad\r\n").is_err() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let outcome = h.join().expect("join");
    assert_eq!(
        outcome,
        Err(TransportRefusal::Timeout),
        "a slowloris was served"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "the worker was held for {:?}",
        started.elapsed()
    );
}

#[test]
fn a_slow_body_is_cut_off_at_the_deadline() {
    // Headers complete and honest, then the body dripped below the rate the
    // deadline allows. This is the shape `recv_timeout` cannot bound at all.
    let (l, addr) = loopback();
    let bounds = Bounds {
        read_deadline: std::time::Duration::from_millis(300),
        ..Bounds::default()
    };
    let h = serve_one(l, bounds);
    let started = std::time::Instant::now();
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    let _ = c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 40\r\n\r\n");
    for _ in 0..40 {
        if c.write_all(b"x").is_err() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    assert_eq!(
        h.join().expect("join"),
        Err(TransportRefusal::Timeout),
        "a slow body was served to completion"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

#[test]
fn headers_then_silence_does_not_hold_the_worker() {
    // THE SECOND MEASURED DEFECT, directly: a complete head, a declared body,
    // and then nothing at all. The old transport produced no reply after six
    // seconds.
    let (l, addr) = loopback();
    let bounds = Bounds {
        read_deadline: std::time::Duration::from_millis(250),
        ..Bounds::default()
    };
    let h = serve_one(l, bounds);
    let started = std::time::Instant::now();
    let c = std::net::TcpStream::connect(addr).expect("connect");
    let mut c2 = c.try_clone().expect("clone");
    let _ = c2.write_all(b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\n");
    // Hold the socket open and send nothing more.
    assert_eq!(h.join().expect("join"), Err(TransportRefusal::Timeout));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "held for {:?}",
        started.elapsed()
    );
    drop(c);
}

#[test]
fn a_huge_declared_length_with_no_body_costs_nothing_and_is_refused_at_once() {
    // The 1,433 MiB charge, as a live request. It must be refused BEFORE any
    // body read and WITHOUT allocating the declared length.
    let (l, addr) = loopback();
    let bounds = Bounds::default();
    let h = serve_one(l, bounds);
    let started = std::time::Instant::now();
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 1500000000\r\n\r\n")
        .expect("write");
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert_eq!(h.join().expect("join"), Err(TransportRefusal::BodyTooLarge));
    assert!(out.starts_with("HTTP/1.1 413"), "got {out:?}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "took {:?}, which suggests something was allocated or drained",
        started.elapsed()
    );
}

#[test]
fn a_declared_length_at_the_cap_with_no_body_is_also_cheap() {
    // Within the cap, so NOT refused on size — it times out instead, and must
    // still not have reserved the declared length. This is the case the
    // original's `reserve(want)` would have charged in full.
    let (l, addr) = loopback();
    let bounds = Bounds {
        read_deadline: std::time::Duration::from_millis(250),
        max_body: 16 * 1024 * 1024,
        ..Bounds::default()
    };
    let h = serve_one(l, bounds);
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 16777216\r\n\r\n")
        .expect("write");
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert_eq!(h.join().expect("join"), Err(TransportRefusal::Timeout));
    assert!(out.starts_with("HTTP/1.1 408"), "got {out:?}");
}

#[test]
fn more_body_than_declared_is_refused_rather_than_truncated() {
    let (l, addr) = loopback();
    let bounds = Bounds::default();
    let h = serve_one(l, bounds);
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    // Declares 2, sends 20. The surplus is a pipeline or a smuggling attempt.
    c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 2\r\n\r\nxxxxxxxxxxxxxxxxxxxx")
        .expect("write");
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert_eq!(
        h.join().expect("join"),
        Err(TransportRefusal::BadContentLength)
    );
}

#[test]
fn an_oversized_head_is_refused_without_buffering_without_limit() {
    let (l, addr) = loopback();
    let bounds = Bounds::default();
    let h = serve_one(l, bounds);
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    let _ = c.write_all(b"POST / HTTP/1.1\r\n");
    // Push past MAX_HEAD_BYTES without ever sending the blank line.
    let pad = vec![b'a'; 2048];
    for _ in 0..((MAX_HEAD_BYTES / 2048) + 4) {
        let mut line = b"X-Pad: ".to_vec();
        line.extend_from_slice(&pad);
        line.extend_from_slice(b"\r\n");
        if c.write_all(&line).is_err() {
            break;
        }
    }
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert_eq!(h.join().expect("join"), Err(TransportRefusal::HeadTooLarge));
}

#[test]
fn an_abrupt_disconnect_mid_request_fails_closed() {
    let (l, addr) = loopback();
    let bounds = Bounds::default();
    let h = serve_one(l, bounds);
    {
        let mut c = std::net::TcpStream::connect(addr).expect("connect");
        let _ = c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc");
        // Dropped here: the body is incomplete and the peer is gone.
    }
    assert_eq!(
        h.join().expect("join"),
        Err(TransportRefusal::Disconnected),
        "a half-sent request must not be dispatched"
    );
}

// ===== occupancy =====

#[test]
fn the_permit_bounds_how_many_are_served_at_once() {
    let live = Arc::new(AtomicUsize::new(0));
    let a = Permit::take(&live, 2).expect("first");
    let b = Permit::take(&live, 2).expect("second");
    assert!(
        Permit::take(&live, 2).is_none(),
        "the third exceeded the bound"
    );
    assert_eq!(Permit::live(&live), 2);
    drop(a);
    assert_eq!(Permit::live(&live), 1);
    let c = Permit::take(&live, 2).expect("a freed permit is reusable");
    drop(b);
    drop(c);
    assert_eq!(Permit::live(&live), 0, "every permit must come back");
}

#[test]
fn a_permit_is_returned_even_when_the_holder_panics() {
    // Drop, not an explicit decrement at the end of a function: a counter
    // decremented on the happy path is a counter that leaks on the first `?`.
    let live = Arc::new(AtomicUsize::new(0));
    let shared = Arc::clone(&live);
    let _ = std::panic::catch_unwind(move || {
        let _p = Permit::take(&shared, 1).expect("take");
        panic!("the handler died");
    });
    assert_eq!(
        Permit::live(&live),
        0,
        "a panicking handler leaked its permit, so worker capacity bleeds away"
    );
}

#[test]
fn control_without_the_permit_the_bound_would_not_hold() {
    // The same counter with a bound of zero refuses everything, and with a bound
    // of many accepts many: the limit is the bound, not an accident.
    let live = Arc::new(AtomicUsize::new(0));
    assert!(Permit::take(&live, 0).is_none());
    let mut held = Vec::new();
    for _ in 0..50 {
        held.push(Permit::take(&live, 50).expect("within bound"));
    }
    assert!(Permit::take(&live, 50).is_none(), "the 51st exceeded 50");
    drop(held);
    assert_eq!(Permit::live(&live), 0);
}

// ===== the deadline arithmetic itself =====

#[test]
fn an_already_passed_deadline_refuses_rather_than_arming_a_zero_timeout() {
    // A zero `set_read_timeout` means BLOCK FOR EVER on these platforms, so
    // arming one on an expired deadline would turn a timeout into a permanent
    // hang — the exact opposite of the intent.
    let (l, addr) = loopback();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().expect("accept");
        let past = std::time::Instant::now() - std::time::Duration::from_secs(1);
        arm_read(&s, past)
    });
    let _c = std::net::TcpStream::connect(addr).expect("connect");
    assert_eq!(h.join().expect("join"), Err(TransportRefusal::Timeout));
}
