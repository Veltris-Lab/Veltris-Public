//! Tests for the authenticated Windows signing IPC.
//!
//! All of these run as ONE Windows account, which bounds what they can show.
//! Read `win_sign_ipc`'s closing note: the rejection path is exercised by
//! authorizing a principal other than the test's own and watching a real
//! connection be refused, which proves the comparison, the refusal, the reply
//! and the record. It does not prove that the kernel denies a different
//! non-privileged account at the pipe's DACL, because no second account exists
//! here to be denied. That is an open requirement, not a passing test.

use super::*;
use std::sync::mpsc;

/// A principal that is definitely not this test's account: `S-1-5-18`, local
/// SYSTEM. Used as "some other account" for the refusal tests. Nothing runs as
/// it here; it is a valid SID to compare against, which is all that is needed.
fn another_principal() -> Sid {
    use windows_sys::Win32::Security::{CreateWellKnownSid, WinLocalSystemSid};
    let mut buf = vec![0u8; 68];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is at least SECURITY_MAX_SID_SIZE; `len` is its size.
    let ok = unsafe {
        CreateWellKnownSid(
            WinLocalSystemSid,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as PSID,
            &mut len,
        )
    };
    assert_ne!(
        ok,
        0,
        "CreateWellKnownSid failed: {}",
        io::Error::last_os_error()
    );
    buf.truncate(len as usize);
    Sid { bytes: buf }
}

fn unique_pipe(tag: &str) -> String {
    // The pipe namespace is machine-wide, so a fixed name makes two concurrent
    // test runs fight over one endpoint and fail in a way that looks like a
    // code defect.
    format!(
        r"\\.\pipe\veltris-sign-test-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

fn temp_ledger(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!(
        "veltris-sign-ledger-{}-{}-{}.txt",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    p
}

fn terms(nonce: &str, expires: u64) -> Terms {
    Terms {
        chain_id: 0x564C_5450,
        to: "tvltr1qqexampletestonlyaddress".into(),
        amount_stardust: 100_000_000,
        fee_stardust: 238,
        nonce: nonce.into(),
        expires_at_ms: expires,
    }
}

/// Run one exchange: a server thread serving exactly one request, and a client
/// sending `wire`. Returns what the server decided and what the client read.
fn exchange(
    tag: &str,
    authorized: Sid,
    ledger_path: &Path,
    now_ms: u64,
    wire: String,
) -> (Served, String, usize) {
    let pipe = unique_pipe(tag);
    let mut server = SigningServer::create_unchecked(&pipe, &authorized).expect("create pipe");
    let mut ledger = NonceLedger::load(ledger_path).expect("ledger");
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<(Served, usize)>();
    let pipe_for_client = pipe.clone();

    let h = std::thread::spawn(move || {
        ready_tx.send(()).ok();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        let served = server
            .serve_one(&mut ledger, now_ms, move |_client, t| {
                c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(format!("authorization-over-{}", t.digest()))
            })
            .expect("serve_one");
        done_tx
            .send((served, calls.load(std::sync::atomic::Ordering::SeqCst)))
            .ok();
    });

    ready_rx.recv().expect("server thread started");
    // The server may not have reached ConnectNamedPipe yet; CreateFileW on a
    // pipe that exists but is not yet listening succeeds and blocks, because
    // the pipe instance was created before the thread was spawned.
    let reply = (|| -> io::Result<String> {
        let wname: Vec<u16> = OsStr::new(&pipe_for_client)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let fh = unsafe {
            windows_sys::Win32::Storage::FileSystem::CreateFileW(
                wname.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if fh == INVALID_HANDLE_VALUE || fh.is_null() {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedHandle::from_raw_handle(fh as _) };
        let mut f = std::fs::File::from(owned);
        f.write_all(wire.as_bytes())?;
        f.flush()?;
        let mut s = String::new();
        let _ = f.read_to_string(&mut s);
        Ok(s)
    })()
    .expect("client exchange");

    let (served, calls) = done_rx.recv().expect("server finished");
    h.join().expect("server thread");
    let _ = std::fs::remove_file(ledger_path);
    (served, reply, calls)
}

// =====================================================================
// 1. AUTHENTICATION OF THE CALLING PRINCIPAL
// =====================================================================

#[test]
fn the_kernel_names_the_caller_and_the_name_is_this_account() {
    let me = current_account().expect("current account");
    assert!(
        me.to_sid_string().starts_with("S-1-"),
        "a SID should render as S-1-…, got {}",
        me.to_sid_string()
    );
    // The structure is a SID: revision 1, and a sub-authority count that
    // accounts for its length. Checked so a test that compared two identical
    // *garbage* buffers could not pass.
    let b = me.bytes();
    assert_eq!(b[0], 1, "SID revision should be 1");
    let subs = b[1] as usize;
    assert_eq!(
        b.len(),
        8 + 4 * subs,
        "SID length should match its sub-authority count"
    );

    let path = temp_ledger("ident");
    let t = terms("ident-1", u64::MAX);
    let (served, _reply, _) = exchange("ident", me.clone(), &path, 1, t.encode());
    match served {
        Served::Authorized { client, .. } => {
            assert!(
                client.sid.same_principal(&me),
                "the SID the kernel reported for the connection ({}) is not this \
                 account ({})",
                client.sid.to_sid_string(),
                me.to_sid_string()
            );
        }
        other => panic!("expected the request to be authorized, got {other:?}"),
    }
}

// =====================================================================
// 2. REJECTION OF A CROSS-ACCOUNT REQUEST
// =====================================================================

#[test]
fn a_connection_from_an_unauthorized_principal_is_refused() {
    let other = another_principal();
    let path = temp_ledger("cross");
    let t = terms("cross-1", u64::MAX);
    // The server authorizes SYSTEM. The connection is from this test's own
    // account, which is therefore the wrong principal.
    let (served, reply, calls) = exchange("cross", other.clone(), &path, 1, t.encode());
    match &served {
        Served::Refused {
            refusal: Refusal::WrongPrincipal { saw, expected },
            client,
        } => {
            assert_eq!(expected, &other.to_sid_string(), "the expected principal");
            assert_ne!(
                saw, expected,
                "the refusal must name two different principals"
            );
            assert!(
                client.is_some(),
                "a refused caller is still identified, for the record"
            );
        }
        other => panic!("expected WrongPrincipal, got {other:?}"),
    }
    assert_eq!(
        calls, 0,
        "the authorizer must not run for an unauthorized caller"
    );
    assert!(
        reply.contains("refused"),
        "the caller is told, got {reply:?}"
    );
    assert!(
        !reply.contains("authorization="),
        "a refusal must not carry an authorization: {reply:?}"
    );
}

#[test]
fn an_unauthorized_caller_burns_no_nonce() {
    let other = another_principal();
    let path = temp_ledger("cross-ledger");
    let t = terms("cross-2", u64::MAX);
    let pipe = unique_pipe("cross-ledger");
    let mut server = SigningServer::create_unchecked(&pipe, &other).expect("create");
    let mut ledger = NonceLedger::load(&path).expect("ledger");
    let (tx, rx) = mpsc::channel::<()>();
    let wire = t.encode();
    let pc = pipe.clone();
    let hj = std::thread::spawn(move || {
        tx.send(()).ok();
        server
            .serve_one(&mut ledger, 1, |_, _| Ok("never".into()))
            .expect("serve");
        ledger.len()
    });
    rx.recv().unwrap();
    let _ = request_authorization(&pc, &Terms::decode(&wire).unwrap().0);
    let len = hj.join().unwrap();
    assert_eq!(
        len, 0,
        "a refused cross-account request must leave the nonce ledger empty, \
         or a rejected caller can exhaust nonces the real requester needs"
    );
    let _ = std::fs::remove_file(&path);
}

// =====================================================================
// 3. NO FALLBACK TO SAME-ACCOUNT TRUST
// =====================================================================

#[test]
fn create_refuses_to_authorize_its_own_account() {
    let me = current_account().expect("current account");
    let e = SigningServer::create(&unique_pipe("self"), &me)
        .expect_err("authorizing one's own account must be refused");
    assert!(
        e.to_string().contains("same-account trust"),
        "the refusal should say what it is refusing: {e}"
    );
}

#[test]
fn there_is_no_way_to_build_a_server_without_naming_a_principal() {
    // A compile-time property, asserted here as a statement of intent that a
    // reviewer can check against the signature: `create` takes `&Sid`, not
    // `Option<&Sid>`, so "no principal configured" is not representable and
    // cannot therefore default to allowing anyone. If that signature ever
    // gains an Option, this test's comment is the thing that should stop it.
    fn _assert_signature(f: fn(&str, &Sid) -> io::Result<SigningServer>) -> usize {
        f as usize
    }
    assert_ne!(_assert_signature(SigningServer::create), 0);
}

// =====================================================================
// 4. THE PIPE IS REACHABLE BY EXACTLY TWO PRINCIPALS
// =====================================================================

#[test]
fn the_pipe_dacl_the_kernel_holds_names_the_signer_and_one_requester() {
    let me = current_account().expect("me");
    let other = another_principal();
    let server = SigningServer::create(&unique_pipe("dacl"), &other).expect("create");
    // Read back from the HANDLE, not from what the code believes it set.
    let aces = server.observed_dacl().expect("read the pipe's DACL");
    assert_eq!(
        aces.len(),
        2,
        "the pipe should be reachable by exactly two principals, found {aces:?}"
    );
    let names: Vec<&str> = aces.iter().map(|(s, _)| s.as_str()).collect();
    assert!(
        names.contains(&me.to_sid_string().as_str()),
        "the signer's own account should be in the DACL: {names:?}"
    );
    assert!(
        names.contains(&other.to_sid_string().as_str()),
        "the authorized requester should be in the DACL: {names:?}"
    );
    for (name, mask) in &aces {
        assert_ne!(*mask, 0, "{name} has an empty access mask");
        assert_eq!(
            mask & !(FILE_GENERIC_READ | FILE_GENERIC_WRITE),
            0,
            "{name} is granted more than read and write: mask 0x{mask:08x}"
        );
    }
}

#[test]
fn control_the_dacl_check_would_notice_a_third_principal() {
    // Without this, `assert_eq!(aces.len(), 2)` could be passing because the
    // reader always returns two things.
    let me = current_account().expect("me");
    let other = another_principal();
    let three = dacl_for(&[
        (&me, FILE_GENERIC_READ),
        (&other, FILE_GENERIC_READ),
        (&me, FILE_GENERIC_WRITE),
    ])
    .expect("build a three-ACE DACL");
    // SAFETY: `three` is an initialized ACL of three ACEs.
    let count = unsafe { (*(three.as_ptr() as *const ACL)).AceCount };
    assert_eq!(
        count, 3,
        "the DACL builder should produce one ACE per entry"
    );
}

// =====================================================================
// 5. OPERATION AND PAYMENT-TERM BINDING
// =====================================================================

#[test]
fn the_digest_changes_with_every_term() {
    let base = terms("bind-1", 9_999);
    let d = base.digest();
    let mut seen = std::collections::BTreeSet::new();
    seen.insert(d.clone());
    for (label, t) in [
        (
            "chain",
            Terms {
                chain_id: 0x564C_5443,
                ..base.clone()
            },
        ),
        (
            "to",
            Terms {
                to: "tvltr1qqsomeoneelse".into(),
                ..base.clone()
            },
        ),
        (
            "amount",
            Terms {
                amount_stardust: base.amount_stardust + 1,
                ..base.clone()
            },
        ),
        (
            "fee",
            Terms {
                fee_stardust: base.fee_stardust + 1,
                ..base.clone()
            },
        ),
        (
            "nonce",
            Terms {
                nonce: "bind-2".into(),
                ..base.clone()
            },
        ),
        (
            "expires",
            Terms {
                expires_at_ms: base.expires_at_ms + 1,
                ..base.clone()
            },
        ),
    ] {
        assert!(
            seen.insert(t.digest()),
            "changing `{label}` did not change the digest, so a signature for one \
             set of terms would be valid for another"
        );
    }
}

#[test]
fn the_canonical_form_cannot_be_confused_by_a_value_containing_a_separator() {
    // Length-prefixed, so these two must differ. With a delimiter they would
    // encode identically and one authorization would cover both.
    let a = Terms {
        to: "abc".into(),
        nonce: "de".into(),
        ..terms("", 1)
    };
    let b = Terms {
        to: "abcde".into(),
        nonce: "".into(),
        ..terms("", 1)
    };
    assert_ne!(
        a.digest(),
        b.digest(),
        "two different sets of terms share a digest"
    );
}

#[test]
fn a_request_whose_digest_does_not_match_its_terms_is_refused() {
    let me = current_account().expect("me");
    let path = temp_ledger("bind");
    let t = terms("bind-3", u64::MAX);
    // Send honest terms with somebody else's digest: the shape of an attempt to
    // have one thing validated and another thing signed.
    let wire = t
        .encode()
        .replace(&t.digest(), &terms("bind-other", u64::MAX).digest());
    let (served, reply, calls) = exchange("bind", me, &path, 1, wire);
    match &served {
        Served::Refused {
            refusal:
                Refusal::TermsNotBound {
                    claimed,
                    recomputed,
                },
            ..
        } => assert_ne!(claimed, recomputed),
        other => panic!("expected TermsNotBound, got {other:?}"),
    }
    assert_eq!(calls, 0, "the authorizer must not see unbound terms");
    assert!(
        !reply.contains("authorization="),
        "nothing authorized: {reply:?}"
    );
}

#[test]
fn an_authorization_echoes_the_digest_of_what_was_asked() {
    let me = current_account().expect("me");
    let path = temp_ledger("echo");
    let t = terms("echo-1", u64::MAX);
    let (served, reply, calls) = exchange("echo", me, &path, 1, t.encode());
    assert!(matches!(served, Served::Authorized { .. }));
    assert_eq!(calls, 1);
    assert!(
        reply.contains(&format!("digest={}", t.digest())),
        "the reply must name the digest it authorized so the requester can check \
         it got an answer to its own question: {reply:?}"
    );
}

// =====================================================================
// 6. EXPIRY AND REPLAY
// =====================================================================

#[test]
fn expired_terms_are_refused() {
    let me = current_account().expect("me");
    let path = temp_ledger("exp");
    let t = terms("exp-1", 1_000);
    let (served, _reply, calls) = exchange("exp", me, &path, 1_000, t.encode());
    assert!(
        matches!(
            served,
            Served::Refused {
                refusal: Refusal::Expired { .. },
                ..
            }
        ),
        "expiry is inclusive: terms expiring exactly now are not live, got {served:?}"
    );
    assert_eq!(calls, 0);
}

#[test]
fn the_same_nonce_is_refused_the_second_time() {
    let me = current_account().expect("me");
    let path = temp_ledger("replay");
    let t = terms("replay-1", u64::MAX);

    // First time: burnt and authorized.
    {
        let pipe = unique_pipe("replay-a");
        let mut s = SigningServer::create_unchecked(&pipe, &me).unwrap();
        let mut l = NonceLedger::load(&path).unwrap();
        let (tx, rx) = mpsc::channel();
        let pc = pipe.clone();
        let tt = t.clone();
        let j = std::thread::spawn(move || {
            tx.send(()).ok();
            s.serve_one(&mut l, 1, |_, _| Ok("first".into())).unwrap()
        });
        rx.recv().unwrap();
        let _ = request_authorization(&pc, &tt);
        assert!(matches!(j.join().unwrap(), Served::Authorized { .. }));
    }
    assert!(
        NonceLedger::load(&path).unwrap().has(&t.nonce),
        "the nonce should be on disk after the first exchange"
    );

    // Second time, same nonce, a fresh ledger read off the same file.
    let (served, reply, calls) = exchange("replay-b", me, &path, 1, t.encode());
    match &served {
        Served::Refused {
            refusal: Refusal::Replay { nonce },
            ..
        } => {
            assert_eq!(nonce, &t.nonce)
        }
        other => panic!("expected Replay, got {other:?}"),
    }
    assert_eq!(calls, 0, "a replay must never reach the authorizer");
    assert!(!reply.contains("authorization="));
}

#[test]
fn the_ledger_survives_a_restart() {
    let path = temp_ledger("restart");
    {
        let mut l = NonceLedger::load(&path).unwrap();
        assert!(l.is_empty());
        l.burn("restart-1").unwrap();
        l.burn("restart-2").unwrap();
    } // dropped: this is the "process exited" boundary

    let l2 = NonceLedger::load(&path).unwrap();
    assert_eq!(
        l2.len(),
        2,
        "a restarted signer forgot what it had already done"
    );
    assert!(l2.has("restart-1") && l2.has("restart-2"));
    assert!(
        !l2.has("restart-3"),
        "and it must not invent nonces it never saw"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_nonce_with_a_line_break_is_refused_rather_than_escaped() {
    let path = temp_ledger("lf");
    let mut l = NonceLedger::load(&path).unwrap();
    assert!(
        l.burn("a\nb").is_err(),
        "a two-line nonce would burn the wrong thing"
    );
    assert!(l.burn("a\rb").is_err());
    assert!(l.burn("").is_err());
    assert_eq!(l.len(), 0);
    let _ = std::fs::remove_file(&path);
}

// =====================================================================
// 7. THE BURN-BEFORE-SIGN ORDERING
// =====================================================================

#[test]
fn the_nonce_is_durable_before_the_authorizer_runs() {
    // The crash this ordering exists for cannot be staged in a unit test, so
    // the ordering itself is what is asserted: by the time the authorizer is
    // called, the nonce is already readable from disk BY A SEPARATE LEDGER
    // INSTANCE -- which is what a restarted process would do.
    let me = current_account().expect("me");
    let path = temp_ledger("order");
    let pipe = unique_pipe("order");
    let t = terms("order-1", u64::MAX);
    let mut s = SigningServer::create_unchecked(&pipe, &me).unwrap();
    let mut l = NonceLedger::load(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    let pc = pipe.clone();
    let tc = t.clone();
    let p2 = path.clone();
    let j = std::thread::spawn(move || {
        tx.send(()).ok();
        s.serve_one(&mut l, 1, move |_, inner| {
            let on_disk = NonceLedger::load(&p2).unwrap().has(&inner.nonce);
            assert!(
                on_disk,
                "the authorizer ran before the nonce was durable: a crash here \
                 would leave a signature with no record of it, and the same nonce \
                 would authorize a second payment"
            );
            Ok("ordered".into())
        })
        .unwrap()
    });
    rx.recv().unwrap();
    let _ = request_authorization(&pc, &tc);
    assert!(matches!(j.join().unwrap(), Served::Authorized { .. }));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_declined_authorization_still_leaves_the_nonce_burnt() {
    let me = current_account().expect("me");
    let path = temp_ledger("declined");
    let pipe = unique_pipe("declined");
    let t = terms("declined-1", u64::MAX);
    let mut s = SigningServer::create_unchecked(&pipe, &me).unwrap();
    let mut l = NonceLedger::load(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    let pc = pipe.clone();
    let tc = t.clone();
    let j = std::thread::spawn(move || {
        tx.send(()).ok();
        let served = s
            .serve_one(&mut l, 1, |_, _| Err("the wallet said no".into()))
            .unwrap();
        (served, l.has(&tc.nonce))
    });
    rx.recv().unwrap();
    let _ = request_authorization(&pc, &t);
    let (served, burnt) = j.join().unwrap();
    assert!(matches!(
        served,
        Served::Refused {
            refusal: Refusal::AuthorizerDeclined(_),
            ..
        }
    ));
    assert!(
        burnt,
        "a declined request must still burn its nonce, or the same terms can be \
         re-offered until something lets them through"
    );
    let _ = std::fs::remove_file(&path);
}

// =====================================================================
// 8. FAIL-CLOSED WHEN A SIDE GOES AWAY
// =====================================================================

#[test]
fn a_requester_that_dies_mid_request_authorizes_nothing() {
    let me = current_account().expect("me");
    let path = temp_ledger("halfdead");
    let pipe = unique_pipe("halfdead");
    let mut s = SigningServer::create_unchecked(&pipe, &me).unwrap();
    let mut l = NonceLedger::load(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    let pc = pipe.clone();
    let j = std::thread::spawn(move || {
        tx.send(()).ok();
        let served = s.serve_one(&mut l, 1, |_, _| Ok("should not happen".into()));
        (served, l.len())
    });
    rx.recv().unwrap();
    // Connect, send HALF a request -- no terminator -- then drop the handle.
    {
        let wname: Vec<u16> = OsStr::new(&pc)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let fh = unsafe {
            windows_sys::Win32::Storage::FileSystem::CreateFileW(
                wname.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        assert!(fh != INVALID_HANDLE_VALUE && !fh.is_null());
        let owned = unsafe { OwnedHandle::from_raw_handle(fh as _) };
        let mut f = std::fs::File::from(owned);
        f.write_all(b"chain_id=1412763216\nto=3:abc\n").unwrap();
        f.flush().unwrap();
    } // handle dropped: the requester is gone

    let (served, burnt) = j.join().unwrap();
    let served = served.expect("the server should answer, not error out");
    // `client: None` on purpose: the kernel names a caller only once it has
    // spoken, and this one never finished speaking. Recording None is the
    // honest answer; inventing an identity for an incomplete request would be
    // the only thing worse than not having one.
    assert!(
        matches!(&served, Served::Refused { client: None, .. }),
        "an unfinished request has no identified caller: {served:?}"
    );
    match &served {
        Served::Refused { refusal, .. } => assert!(
            matches!(refusal, Refusal::Malformed(_)),
            "a half-sent request should be refused as malformed, got {refusal:?}"
        ),
        other => panic!("a half-sent request must not be authorized: {other:?}"),
    }
    assert_eq!(
        burnt, 0,
        "a request that never arrived must not burn a nonce"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_signer_that_is_gone_gives_the_requester_an_error_not_a_signature() {
    // No server at all: the requester must fail to connect rather than proceed
    // on some default.
    let e = request_authorization(&unique_pipe("absent"), &terms("absent-1", u64::MAX))
        .expect_err("connecting to a pipe nobody serves must fail");
    assert!(
        e.raw_os_error().is_some(),
        "the failure should be the OS's, got {e}"
    );
}

// =====================================================================
// 9. THE PARSER
// =====================================================================

#[test]
fn the_wire_form_round_trips_and_rejects_a_bad_length_prefix() {
    let t = terms("rt-1", 4_242);
    let (back, claimed) = Terms::decode(&t.encode()).expect("round trip");
    assert_eq!(back, t);
    assert_eq!(claimed, t.digest());

    let lying = t.encode().replace(
        &format!("to={}:", t.to.len()),
        &format!("to={}:", t.to.len() + 70),
    );
    let e = Terms::decode(&lying).expect_err("a wrong length prefix must be refused");
    assert!(e.contains("declares"), "{e}");

    for missing in ["chain_id", "amount", "fee", "expires", "digest"] {
        let without: String = t
            .encode()
            .lines()
            .filter(|l| !l.starts_with(&format!("{missing}=")))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            Terms::decode(&without).is_err(),
            "a request with no `{missing}` was accepted"
        );
    }
}

// ---------------------------------------------------------------------------
// THE DACL, EVALUATED BY WINDOWS RATHER THAN BY US
//
// Every test above runs as one account, so none opens a connection *as* another
// principal. `observed_dacl` proves what was written into the ACL; these prove
// what the kernel would DECIDE from it, by asking its own evaluator. Still not a
// live cross-account connection — see `effective_rights_for`.
// ---------------------------------------------------------------------------

/// A principal that is neither this account nor the authorized requester.
fn a_third_principal() -> Sid {
    // Well-known and certainly not us: the built-in Guests group.
    use windows_sys::Win32::Security::{CreateWellKnownSid, WinBuiltinGuestsSid};
    let mut buf = vec![0u8; 256];
    let mut len = buf.len() as u32;
    // SAFETY: buffer and length are ours; the call writes at most `len` bytes.
    let ok = unsafe {
        CreateWellKnownSid(
            WinBuiltinGuestsSid,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut len,
        )
    };
    assert!(
        ok != 0,
        "CreateWellKnownSid failed: {}",
        std::io::Error::last_os_error()
    );
    buf.truncate(len as usize);
    Sid::from_bytes_for_test(buf)
}

#[test]
fn the_kernel_grants_the_authorized_requester_access_to_the_pipe() {
    // The positive control. Without it the denial test below would pass on a
    // pipe nobody can reach, which is not the property anyone wants.
    let other = another_principal();
    let name = unique_pipe("eff-pos");
    let server = SigningServer::create_unchecked(&name, &other).expect("create");
    let rights = server.effective_rights_for(&other).expect("evaluate");
    assert!(
        rights != 0,
        "the kernel grants the AUTHORIZED requester nothing, so this pipe is unreachable"
    );
}

#[test]
fn the_kernel_grants_a_third_principal_nothing_on_the_pipe() {
    // This is the half one account could not test: not "our code compares SIDs
    // and refuses", but "Windows, evaluating its own DACL, grants a stranger no
    // access at all".
    let other = another_principal();
    let third = a_third_principal();
    let name = unique_pipe("eff-neg");
    let server = SigningServer::create_unchecked(&name, &other).expect("create");

    let granted = server.effective_rights_for(&third).expect("evaluate");
    assert_eq!(
        granted, 0,
        "Windows grants a third principal {granted:#x} on this pipe; the DACL is wider than intended"
    );

    // And the two principals are genuinely different, so the assertion above is
    // about a stranger rather than about the same SID twice.
    assert!(
        !third.same_principal(&other),
        "the 'third' principal is the authorized one, so this test proves nothing"
    );
}

#[test]
fn the_pipe_has_no_null_dacl() {
    // A NULL DACL grants every principal everything, and would make
    // `effective_rights_for` return 0 for nobody. `effective_rights_for` refuses
    // rather than reporting a mask in that case; this asserts it never happens.
    let other = another_principal();
    let name = unique_pipe("eff-null");
    let server = SigningServer::create_unchecked(&name, &other).expect("create");
    let r = server.effective_rights_for(&other);
    assert!(r.is_ok(), "effective_rights_for refused: {:?}", r.err());
}

#[test]
fn the_signer_itself_can_still_reach_its_own_pipe() {
    // The server must be able to serve; an ACL that locked out the owner would
    // be fail-closed in the least useful possible way.
    let other = another_principal();
    let name = unique_pipe("eff-self");
    let server = SigningServer::create_unchecked(&name, &other).expect("create");
    let me = current_account().expect("own sid");
    let rights = server.effective_rights_for(&me).expect("evaluate");
    assert!(
        rights != 0,
        "the signer has no access to the pipe it created"
    );
}

#[test]
fn control_the_same_evaluation_grants_that_third_principal_access_when_the_dacl_names_it() {
    // Proves `the_kernel_grants_a_third_principal_nothing_on_the_pipe` measures
    // the DACL and not something about that SID: authorize the very same
    // principal and the very same call returns non-zero.
    let third = a_third_principal();
    let name = unique_pipe("eff-ctl");
    let server = SigningServer::create_unchecked(&name, &third).expect("create");
    let granted = server.effective_rights_for(&third).expect("evaluate");
    assert!(
        granted != 0,
        "the evaluator returns 0 even for a principal the DACL names, so the \
         denial test cannot distinguish denied from unevaluable"
    );
}

// ---------------------------------------------------------------------------
// PARSING A SID BACK, which is what makes the boundary deployable
// ---------------------------------------------------------------------------

#[test]
fn a_sid_round_trips_through_its_string_form() {
    let me = current_account().expect("own sid");
    let s = me.to_sid_string();
    assert!(s.starts_with("S-1-"), "unexpected rendering {s:?}");
    let back = Sid::from_sid_string(&s).expect("parse back");
    assert!(
        back.same_principal(&me),
        "a SID did not survive its own string form"
    );
}

#[test]
fn an_account_name_is_refused_rather_than_resolved() {
    // Resolving a name can reach a domain controller — a network call on a path
    // whose entire purpose is to decide trust locally. A mistyped name must fail
    // here, not become a lookup.
    for bad in [
        "EXAMPLE-HOST\\exampleuser",
        "User",
        "BUILTIN\\Administrators",
        "Everyone",
        "",
        "s-1-5-18",
    ] {
        assert!(
            Sid::from_sid_string(bad).is_err(),
            "resolved or accepted {bad:?}, which must never happen"
        );
    }
}

#[test]
fn a_malformed_sid_string_is_an_error_not_a_silent_everyone() {
    // The failure mode that matters: a parse that quietly yielded a
    // broad principal would authorize the world.
    for bad in ["S-1-", "S-1-5-21-", "S-1-x-y", "S-1-5-21-nonsense"] {
        assert!(Sid::from_sid_string(bad).is_err(), "accepted {bad:?}");
    }
}

#[test]
fn a_parsed_well_known_sid_is_the_same_principal_the_api_builds() {
    // Cross-checks the parser against CreateWellKnownSid rather than against
    // itself: two independent routes to the same principal must agree.
    let built = a_third_principal();
    let parsed = Sid::from_sid_string(&built.to_sid_string()).expect("parse");
    assert!(
        parsed.same_principal(&built),
        "the parser and CreateWellKnownSid disagree about the same principal"
    );
}

#[test]
fn a_parsed_sid_can_authorize_a_requester() {
    // The whole point: a SID that arrived as text can be the authorized
    // requester, which is what an operator naming one in a config file needs.
    let other = another_principal();
    let as_text = other.to_sid_string();
    let parsed = Sid::from_sid_string(&as_text).expect("parse");
    let name = unique_pipe("sid-parse");
    let server = SigningServer::create_unchecked(&name, &parsed).expect("create");
    let rights = server.effective_rights_for(&other).expect("evaluate");
    assert!(
        rights != 0,
        "a requester authorized via its string form got no access"
    );
    let third = a_third_principal();
    assert_eq!(
        server.effective_rights_for(&third).expect("evaluate"),
        0,
        "authorizing via the string form widened the DACL"
    );
}

// =====================================================================
// ITEM 5: THE TWO BOUNDED-I/O LIMITS
//
// `docs/release/M-14-Completion-Scope-2026-12-31.md` section 3 item 5. Both
// halves were bounded in BYTES and not in time, which is not a bound: a caller
// that sends one byte and stops never reaches a byte cap, and a caller that
// never reads its reply never ends a flush. Since `MAX_INSTANCES` is one, either
// one holds the whole service.
//
// WHAT THESE TWO TESTS PIN, and what they do not. They pin that one connection
// cannot hold the pipe indefinitely. They do NOT claim a connection is free: a
// single exchange contains up to two bounded waits in sequence -- the read that
// precedes identification, and the reply flush -- so the worst case for one
// connection is about twice IO_DEADLINE, not once. The upper bounds below are
// written as three times the deadline for that reason and for runner jitter,
// and the lower bound is there so that an operation failing instantly for some
// unrelated reason cannot pass these tests by never waiting at all.
// =====================================================================

/// W5001: a requester that sends half a request and STAYS is released.
///
/// The sibling of `a_requester_that_dies_mid_request_authorizes_nothing`, and
/// the case that one cannot see: there, the client's handle is dropped, so
/// `ReadFile` returns ERROR_BROKEN_PIPE and the server is freed by the client's
/// own exit. Here the client holds its handle open, so nothing frees the server
/// except the deadline.
#[test]
fn w5001_a_requester_that_sends_half_a_request_and_stays_is_released_by_the_deadline() {
    let me = current_account().expect("me");
    let path = temp_ledger("halfstays");
    let pipe = unique_pipe("halfstays");
    let mut s = SigningServer::create_unchecked(&pipe, &me).unwrap();
    let mut l = NonceLedger::load(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    let pc = pipe.clone();
    let j = std::thread::spawn(move || {
        tx.send(()).ok();
        let started = std::time::Instant::now();
        let served = s.serve_one(&mut l, 1, |_, _| Ok("should not happen".into()));
        (served, l.len(), started.elapsed())
    });
    rx.recv().unwrap();

    let wname: Vec<u16> = OsStr::new(&pc)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let fh = unsafe {
        windows_sys::Win32::Storage::FileSystem::CreateFileW(
            wname.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    assert!(fh != INVALID_HANDLE_VALUE && !fh.is_null());
    let owned = unsafe { OwnedHandle::from_raw_handle(fh as _) };
    let mut f = std::fs::File::from(owned);
    // Half a request: no blank-line terminator, and no intention of sending one.
    f.write_all(b"chain_id=1412763216\nto=3:abc\n").unwrap();
    f.flush().unwrap();

    // THE HANDLE IS STILL OPEN HERE, deliberately, and stays open until after
    // the server has been released. If it were dropped first this would be the
    // test that already exists.
    let (served, burnt, took) = j.join().unwrap();
    drop(f);

    let served = served.expect("the server answers rather than erroring out");
    match &served {
        Served::Refused { refusal, client } => {
            assert!(
                matches!(refusal, Refusal::Malformed(_)),
                "a request that never finished arriving is malformed, got {refusal:?}"
            );
            assert!(
                client.is_none(),
                "and the kernel never named it, because it never finished speaking"
            );
        }
        other => panic!("a half-sent request must not be authorized: {other:?}"),
    }
    assert_eq!(burnt, 0, "and no nonce was burnt");
    assert!(
        took >= IO_DEADLINE,
        "W5001: the server returned in {took:?}, sooner than the deadline it was \
         supposed to be waiting on. Something other than the deadline released it, \
         so this test is not measuring the deadline."
    );
    assert!(
        took < IO_DEADLINE * 3,
        "W5001: the server was held for {took:?}. The read that precedes \
         identification is not bounded in time, so one caller sending one byte \
         holds the only pipe instance for as long as it likes."
    );
    let _ = std::fs::remove_file(&path);
}

/// W5002: a requester that never reads its reply does not hold the pipe.
///
/// This is the limitation the source itself recorded: "an authorized requester
/// that connects, sends a valid request and then never reads the reply holds the
/// single pipe instance... bounding it needs overlapped I/O and a deadline, and
/// that is recorded as open rather than hidden here."
///
/// Note what is NOT weakened. The flush still happens and still waits for the
/// client to read, because a reply discarded by `DisconnectNamedPipe` is a reply
/// truncated in the middle of its digest -- which this module's own test caught
/// once already. The only change is that the wait now ends.
#[test]
fn w5002_a_requester_that_never_reads_its_reply_is_released_by_the_deadline() {
    let me = current_account().expect("me");
    let path = temp_ledger("noread");
    let pipe = unique_pipe("noread");
    let mut s = SigningServer::create_unchecked(&pipe, &me).unwrap();
    let mut l = NonceLedger::load(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    let pc = pipe.clone();
    let j = std::thread::spawn(move || {
        tx.send(()).ok();
        let started = std::time::Instant::now();
        let served = s.serve_one(&mut l, 1, |_, t| {
            Ok(format!("authorization-over-{}", t.digest()))
        });
        (served, started.elapsed())
    });
    rx.recv().unwrap();

    let wire = terms("never-read-the-reply", u64::MAX).encode();
    let wname: Vec<u16> = OsStr::new(&pc)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let fh = unsafe {
        windows_sys::Win32::Storage::FileSystem::CreateFileW(
            wname.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    assert!(fh != INVALID_HANDLE_VALUE && !fh.is_null());
    let owned = unsafe { OwnedHandle::from_raw_handle(fh as _) };
    let mut f = std::fs::File::from(owned);
    f.write_all(wire.as_bytes()).unwrap();
    f.flush().unwrap();
    // AND NEVER READS. No `read_to_string` here; that is the whole point.

    let (served, took) = j.join().unwrap();
    drop(f);

    let served = served.expect("the server answers rather than erroring out");
    assert!(
        matches!(&served, Served::Authorized { .. }),
        "the request was valid and from the authorized principal, so it is \
         authorized -- the reply simply goes uncollected: {served:?}"
    );
    assert!(
        took < IO_DEADLINE * 3,
        "W5002: the server was held for {took:?} by a requester that never read its \
         reply. `FlushFileBuffers` on a named pipe does not return until the client \
         has read everything, so without a deadline this is indefinite, and \
         MAX_INSTANCES is one."
    );
    let _ = std::fs::remove_file(&path);
}
